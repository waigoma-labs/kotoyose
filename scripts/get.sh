#!/usr/bin/env bash
#
# Kotoyose を 1 行で入れる。配布パッケージを取得し、SHA-256 を確かめてから入れる。
#
#   curl -fsSL https://raw.githubusercontent.com/waigoma-labs/kotoyose/main/scripts/get.sh | bash
#   curl -fsSL …/scripts/get.sh | bash -s -- child --enroll <code> --name <name>
#
# sudo は使わず、今のユーザーのホームの下だけに入れる。
# 途中で切れたスクリプトを実行しないよう、全体を関数にして最後の行で呼ぶ。

set -euo pipefail

REPO=waigoma-labs/kotoyose
MANAGED="# managed-by kotoyose get.sh"

usage() {
  cat <<'TEXT'
Install Kotoyose for the current user (Linux x64).

Usage: get.sh [host|child] [options]

  host                Install the Kotoyose host (default)
  child               Install the child app that connects this machine to a host

Options:
  --version <x.y.z>   Install this version instead of the latest release
  --port <number>     host: port of the Console (default 8000)
  --enroll <code>     child: enroll with this code from Machines > Children
  --name <name>       child: name of this machine (required with --enroll)
  -h, --help          Show this help
TEXT
}

say() { printf '%s\n' "$*"; }
fail() { printf 'Error: %s\n' "$*" >&2; exit 1; }

fetch() { curl --proto '=https' --tlsv1.2 -fsSL --retry 3 --connect-timeout 20 "$@"; }

has_user_systemd() {
  command -v systemctl >/dev/null && systemctl --user show-environment >/dev/null 2>&1
}

# ログアウトしても動き続けるようにする。権限が無ければ、実行する行だけを示す。
keep_running_after_logout() {
  local user
  user=$(id -un)
  command -v loginctl >/dev/null || return 0
  if [[ $(loginctl show-user "$user" --property=Linger --value 2>/dev/null) == yes ]]; then return 0; fi
  if loginctl --no-ask-password enable-linger "$user" 2>/dev/null; then return 0; fi
  say "To keep it running after you log out, run: sudo loginctl enable-linger $user"
}

latest_version() {
  local url
  url=$(fetch -I -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest") \
    || fail "could not look up the latest release. Check the network connection."
  printf '%s' "${url##*/v}"
}

# download <folder> <version> : 照合して展開し、展開先を package に入れる。
download() {
  local folder=$1-$2 base="https://github.com/$REPO/releases/download/v$2" archive expected actual
  archive=$folder-linux-x64.tar.gz
  say "Downloading $archive"
  fetch -o "$work/$archive" "$base/$archive" \
    || fail "could not download $archive. A new release needs some minutes until its packages are ready."
  fetch -o "$work/$archive.sha256" "$base/$archive.sha256" || fail "could not download the checksum of $archive."
  expected=$(cut -d' ' -f1 "$work/$archive.sha256")
  actual=$(sha256sum "$work/$archive" | cut -d' ' -f1)
  [[ $expected =~ ^[0-9a-f]{64}$ && $expected == "$actual" ]] || fail "the checksum of $archive does not match. Nothing was installed."
  mkdir "$work/package"
  tar --no-same-owner -xzf "$work/$archive" -C "$work/package"
  package=$work/package/$folder
  [[ -d $package ]] || fail "$archive does not have the expected contents."
}

install_child() {
  local app=$HOME/.local/bin/kotoyose-child-app systemd=false
  download kotoyose-child "$version"
  if has_user_systemd; then systemd=true; fi
  if $systemd; then "$package/install.sh" --systemd >/dev/null; else "$package/install.sh" >/dev/null; fi
  say "Installed the Kotoyose child $version."

  if [[ -n $code ]]; then
    # 接続できない間 enroll は試し続ける。コードの期限 (5 分) を過ぎたら待っても無駄なので止める。
    # サービスは KOTOYOSE_CHILD_HOME を受け取らないので、登録も既定の場所へ書く。
    if $systemd; then unset KOTOYOSE_CHILD_HOME; fi
    timeout 300 "$app" enroll "$code" --name "$name" \
      || fail "the child is installed, but it could not be enrolled. Issue a new code in the Console, then run: $app enroll <code> --name $name"
    say "Enrolled as $name."
  fi

  if ! $systemd; then
    say "This machine has no systemd user session, so start the child yourself: $app run"
  elif [[ -n $code ]]; then
    systemctl --user restart kotoyose-child.service
    keep_running_after_logout
    say "The child is running. It appears in the Console under Machines > Children."
  else
    say "Issue a code in the Console (Machines > Children), then run:"
    say "  $app enroll <code> --name <name> && systemctl --user restart kotoyose-child.service"
  fi
}

write_host_unit() {
  local unit=$1 path
  if [[ -e $unit || -L $unit ]] && { [[ -L $unit ]] || [[ $(head -n 1 "$unit") != "$MANAGED" ]]; }; then
    fail "$unit was not made by this installer. Remove or rename it first."
  fi
  [[ $PATH != *$'\n'* ]] || fail "PATH contains a line break."
  # 今の PATH を残す。systemd の既定の PATH には、ホームの下に入れた AI CLI が含まれない。
  # AI CLI の公式インストーラーはここへ入れる。後から入れても見つかるように、まだ無くても足す。
  path=$PATH
  [[ :$path: == *":$HOME/.local/bin:"* ]] || path+=":$HOME/.local/bin"
  path=${path//\\/\\\\}
  path=${path//\"/\\\"}
  path=${path//%/%%}
  mkdir -p "$(dirname "$unit")"
  cat > "$unit.new" <<UNIT
$MANAGED
# To change this service, use: systemctl --user edit kotoyose.service
[Unit]
Description=Kotoyose

[Service]
WorkingDirectory=%h/.config/kotoyose
EnvironmentFile=-%h/.config/kotoyose/env
Environment="PATH=$path"
ExecStart=%h/.local/lib/kotoyose/bin/kotoyose-server
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
UNIT
  mv -f "$unit.new" "$unit"
}

# 同じ機械のほかの利用者からも開けるので、最初からパスワードを付ける。Secrets もこれが無いと使えない。
new_password() { od -An -N 16 -tx1 /dev/urandom | tr -d ' \n'; }

write_host_env() {
  (
    umask 077
    cat > "$1" <<ENV
# Settings of the Kotoyose host. After a change: systemctl --user restart kotoyose.service
PORT=$2

# User name and password of the Console.
KOTOYOSE_BASIC_USER=admin
KOTOYOSE_TOKEN=$3
# Listen on every network interface instead of this machine only.
# HOST=0.0.0.0

# Port for child machines (Machines > Children).
# KOTOYOSE_CHILD_PORT=8443
ENV
  )
}

port_in_use() { (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }

# systemd と同じく、env に書かれた最後の PORT を使う。
configured_port() {
  [[ -f $1 ]] || return 0
  sed -n 's/^PORT=\([0-9]\{1,5\}\)[[:space:]]*$/\1/p' "$1" | tail -n 1
}

say_login() {
  [[ -z $1 ]] || say "User name: admin  Password: $1"
  say "The password is kept in ~/.config/kotoyose/env"
}

install_host() {
  local app=$HOME/.local/lib/kotoyose config=$HOME/.config/kotoyose
  local unit=$HOME/.config/systemd/user/kotoyose.service running=false systemd=false file current password=""
  if has_user_systemd; then
    systemd=true
    if systemctl --user is-active --quiet kotoyose.service; then running=true; fi
  fi
  current=$(configured_port "$config/env")
  if [[ -n $current && -n $port && $current != "$port" ]]; then
    fail "the port is already set to $current. Change PORT in $config/env instead."
  fi
  port=${port:-${current:-8000}}
  if ! $running && port_in_use "$port"; then
    fail "port $port is already in use. If Kotoyose already runs here, update it from Settings > Updates. Otherwise choose another port with --port."
  fi

  download kotoyose "$version"
  mkdir -p "$app/bin" "$config"
  for file in kotoyose-server kotoyose-cli; do
    install -m 755 "$package/bin/$file" "$app/bin/.$file.new"
    mv -f "$app/bin/.$file.new" "$app/bin/$file"
  done
  rm -rf -- "$app/licenses"
  cp -R "$package/licenses" "$package/LICENSE" "$app/"
  if [[ ! -e $config/env ]]; then
    password=$(new_password)
    write_host_env "$config/env" "$port" "$password"
  fi
  say "Installed Kotoyose $version."

  if ! $systemd; then
    say "This machine has no systemd user session, so start Kotoyose yourself:"
    say "  cd ~/.config/kotoyose && set -a && . ./env && set +a && ~/.local/lib/kotoyose/bin/kotoyose-server"
    say "Then open http://localhost:$port/admin/ui"
    say_login "$password"
    return
  fi
  write_host_unit "$unit"
  systemctl --user daemon-reload
  systemctl --user enable --quiet kotoyose.service
  if $running; then
    # 動いている会話を切らないよう、再起動は使う人に任せる。
    say "The previous version is still running, so that conversations are not interrupted."
    say "Switch with \"Restart\" (or \"Restart when chats finish\") on the Updates page of the Console settings, or: systemctl --user restart kotoyose.service"
    return
  fi
  systemctl --user restart kotoyose.service
  for _ in {1..30}; do
    if curl -fs --max-time 2 -o /dev/null "http://127.0.0.1:$port/health"; then
      keep_running_after_logout
      say "Kotoyose is running. Open http://localhost:$port/admin/ui"
      say_login "$password"
      return
    fi
    sleep 1
  done
  fail "Kotoyose did not start. See: journalctl --user -u kotoyose.service"
}

main() {
  local kind=host version="" code="" name="" port="" package="" option
  case ${1:-} in host | child) kind=$1; shift ;; esac
  while [[ $# -gt 0 ]]; do
    option=$1
    case $option in
      -h | --help) usage; return ;;
      --version | --enroll | --name | --port)
        [[ $# -ge 2 && -n $2 ]] || fail "$option needs a value."
        case $option in
          --version) version=${2#v} ;;
          --enroll) code=$2 ;;
          --name) name=$2 ;;
          --port) port=$2 ;;
        esac
        shift 2
        ;;
      *) usage >&2; fail "unknown option: $option" ;;
    esac
  done
  if [[ $kind == host ]]; then
    [[ -z $code && -z $name ]] || fail "--enroll and --name are for the child: get.sh child --enroll <code> --name <name>"
    [[ -z $port ]] || { [[ $port =~ ^[1-9][0-9]{0,4}$ ]] && ((port <= 65535)); } || fail "invalid port: $port"
  else
    [[ -z $port ]] || fail "--port is for the host."
    [[ -n $code || -z $name ]] || fail "--name needs --enroll."
    [[ -z $code || $name =~ ^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$ ]] || fail "--enroll needs --name <name> (letters, digits, dot, dash and underscore)."
  fi
  case $(uname -s)-$(uname -m) in
    Linux-x86_64 | Linux-amd64) ;;
    MINGW* | MSYS* | CYGWIN*) fail "on Windows, use KotoyoseChild-Setup from https://github.com/$REPO/releases/latest" ;;
    *) fail "only Linux x64 is supported (this is $(uname -s) $(uname -m))." ;;
  esac
  local tool
  for tool in curl tar gzip sha256sum install timeout; do
    command -v "$tool" >/dev/null || fail "$tool is required."
  done
  [[ -n ${HOME:-} && -d $HOME ]] || fail "HOME is not set."
  [[ $(id -u) != 0 ]] || say "Installing for root. Agents will run with root permissions."

  [[ -n $version ]] || version=$(latest_version)
  [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || fail "invalid version: $version"

  # /tmp は実行を禁じられていることがあるので、ホームの下で展開する。
  mkdir -p "$HOME/.cache"
  work=$(mktemp -d "$HOME/.cache/kotoyose-install.XXXXXX")
  trap 'rm -rf -- "$work"' EXIT
  "install_$kind"
}

main "$@"
