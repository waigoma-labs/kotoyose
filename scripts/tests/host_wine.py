"""The checks of `scripts/test-host-wine.sh`, against a Host that is starting at `argv[1]`. `argv[2]` is its user folder.
`--stopped` instead checks what is left after the Host was killed."""

import json
import os
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

MODEL = "claude/claude-fable-5-2"


def opened(method, path, body=None, headers=None):
    data = None if body is None else json.dumps(body).encode()
    head = {"content-type": "application/json", "origin": base, "x-kotoyose-admin": "1", **(headers or {})}
    try:
        return urllib.request.urlopen(urllib.request.Request(base + path, data, head, method=method), timeout=60)
    except urllib.error.HTTPError as error:
        raise SystemExit(f"{method} {path}: {error.code} {error.read().decode()}") from None


def request(method, path, body=None, headers=None):
    with opened(method, path, body, headers) as answer:
        return answer.read().decode()


def stream(path, body, headers):
    with opened("POST", path, body, headers) as answer:
        for line in answer:
            yield line.decode().rstrip("\r\n")


def shells():
    """The fake PowerShell processes of this Wine prefix, and what they started."""
    found = 0
    for process in Path("/proc").glob("[0-9]*"):
        try:
            mine = f"WINEPREFIX={os.environ['WINEPREFIX']}".encode() in (process / "environ").read_bytes().split(b"\0")
            found += mine and b"powershell.exe" in (process / "cmdline").read_bytes().split(b"\0")[0]
        except OSError:
            continue
    return found


def settle(expected):
    for _ in range(50):
        if shells() == expected:
            break
        time.sleep(0.2)
    return shells()


def wait_until_up():
    for _ in range(120):
        try:
            return json.loads(request("GET", "/health"))
        except OSError:
            time.sleep(0.5)
    raise SystemExit("the Host did not start")


def permission(event):
    """The approval request in a stream event, wherever it is nested."""
    if isinstance(event, dict):
        if "request_id" in event and "title" in event:
            return event
        event = list(event.values())
    return next(filter(None, map(permission, event)), None) if isinstance(event, list) else None


def chat(text, approval="full", decision=None, titles=None):
    body = {"model": MODEL, "stream": True, "messages": [{"role": "user", "content": text}],
            "selection": {"model": MODEL, "place": "host", "approval": approval, "toolset": "boss"}}
    answer = ""
    for line in stream("/admin/chat/completions", body, {"x-kotoyose-detach": "1", "x-kotoyose-approvals": "1"}):
        if not line.startswith("data: {"):
            continue
        event = json.loads(line[6:])
        if "error" in event:
            raise SystemExit(f"chat failed: {event}")
        if asked := permission(event):
            titles.append(asked["title"])
            request("POST", f"/admin/chat/approvals/{asked['request_id']}", {"decision": decision})
        for choice in event.get("choices", []):
            answer += (choice.get("delta") or {}).get("content") or ""
    return answer


def check(what, actual, expected):
    if actual != expected:
        raise SystemExit(f"{what}: expected {expected!r}, got {actual!r}")
    print(f"ok: {what}")


if sys.argv[1] == "--stopped":
    check("nothing is left when the Host is gone", settle(0), 0)
    sys.exit()

base, user = sys.argv[1], Path(sys.argv[2])
home = "C:\\users\\" + user.name
wait_until_up()
state = user / "AppData/Local/kotoyose"
check("the data is in LOCALAPPDATA", [(state / name).is_file() for name in ("kotoyose.db", "master.key")], [True, True])

setup = json.loads(request("GET", "/admin/setup"))
check("the home folder", setup["home"], home)
check("an npm-installed CLI is found", setup["tools"]["claude"]["installed"], True)
check("a missing CLI is not", setup["tools"]["codex"]["installed"], False)
check("the folder picker starts at home", json.loads(request("GET", "/admin/browse"))["current"], home)

request("PUT", "/admin/connections/claude-sub", {
    "driver": "claude", "provider": "claude", "on": "local", "data_policy": "no_training", "show_quota": False,
    "auth": {"kind": "subscription", "config_dir": "~/.claude", "home": None}})
request("PUT", "/admin/places/host", {
    "on": "host", "isolation": "local", "cwd": "~/work", "roots": ["~/work"], "description": None})
request("PUT", "/admin/toolsets/boss", {
    "team": {"models": [MODEL], "toolsets": [], "places": ["host"], "max_approval": "full"}})
check("the settings are saved", (state / "config.yml").is_file(), True)

check("a chat runs in the folder", chat("hello"), f"cwd={home}\\work")

result = json.loads(chat("run:Get-Location\nWrite-Output 日本語\nexit 3"))
check("a background command ends", (result["status"], result["exit_code"]), ("exited", 3))
check("its folder and output", result["output_tail"].split(), [f"{home}\\work", "日本語"])
result = json.loads(chat("run:Write-Output done"))
check("a second one succeeds", (result["status"], result["exit_code"]), ("exited", 0))

titles = []
text = chat("run:Write-Output asked", "edit-auto-ask", "allow_once", titles)
if not text.startswith("{"):
    raise SystemExit(f"approved command: {text!r}, asked {titles}")
result = json.loads(text)
check("below full access it runs once approved", (result["status"], result["output_tail"].split()), ("exited", ["asked"]))
check("the approval says there is no sandbox", titles, ["start_command: Write-Output asked  [no sandbox]"])
check("a refused one does not run", chat("run:Write-Output no", "edit-auto-ask", "reject_once", titles).startswith("denied: "), True)
check("nor one the approval policy forbids", chat("run:Write-Output no", "edit-auto").startswith("denied: "), True)

tree = "Start-Process sleep 300\nStart-Sleep 300"
result = json.loads(chat(f"cancel:{tree}"))
check("a cancelled command ends", result["status"], "killed")
check("with everything it started", settle(0), 0)
chat(f"leave:{tree}")
check("a command outlives its turn", settle(2), 2)
