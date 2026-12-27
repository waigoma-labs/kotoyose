//! `scripts/test-host-wine.sh` が使う、偽の `claude` と偽の `powershell.exe`。本物のモデルや CLI は使わない。
//! 名前 (argv[0]) で動きを変える。`rustc --target x86_64-pc-windows-gnu` だけでビルドできるよう、標準ライブラリだけを使う。
use std::{
    env,
    io::{BufRead, Read, Write},
    net::TcpStream,
    time::Duration,
};

fn main() {
    let name = env::current_exe().unwrap();
    let name = name.file_stem().unwrap().to_string_lossy().to_lowercase();
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--sleep") {
        std::thread::sleep(Duration::from_secs(args[1].parse().unwrap()));
    } else if name == "powershell" {
        powershell(&args);
    } else {
        claude(&args);
    }
}

fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|arg| arg == flag)?;
    args.get(at + 1).map(String::as_str)
}

// ---- PowerShell ------------------------------------------------------------------------------

fn base64(text: &str) -> Vec<u8> {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut bits, mut count) = (Vec::new(), 0u32, 0);
    for byte in text.bytes().filter(|byte| *byte != b'=') {
        bits = bits << 6 | TABLE.iter().position(|b| *b == byte).unwrap() as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

/// 命令の行だけを読む。`Write-Output <文>`・`Get-Location`・`Start-Sleep <秒>`・`exit <番号>` と、
/// 孫のプロセスを残す `Start-Process sleep <秒>`。
fn powershell(args: &[String]) {
    let bytes = base64(after(args, "-EncodedCommand").expect("-EncodedCommand"));
    let units: Vec<u16> = bytes
        .chunks(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    for line in String::from_utf16(&units).unwrap().lines().skip(1) {
        if let Some(text) = line.strip_prefix("Write-Output ") {
            println!("{text}");
        } else if line == "Get-Location" {
            println!("{}", env::current_dir().unwrap().display());
        } else if let Some(seconds) = line.strip_prefix("Start-Sleep ") {
            std::thread::sleep(Duration::from_secs(seconds.parse().unwrap()));
        } else if let Some(seconds) = line.strip_prefix("Start-Process sleep ") {
            std::process::Command::new(env::current_exe().unwrap())
                .args(["--sleep", seconds])
                .spawn()
                .unwrap();
        } else if line.starts_with("exit ") {
            std::process::exit(line[5..].parse().unwrap());
        }
        std::io::stdout().flush().unwrap();
    }
}

// ---- claude ----------------------------------------------------------------------------------

/// JSON の文字列の値を、名前で探す (入れ子は見ない。試験で使う形だけを読めればよい)。
fn field<'a>(json: &'a str, name: &str) -> Option<&'a str> {
    let rest = &json[json.find(&format!("\"{name}\":\""))? + name.len() + 4..];
    let mut end = 0;
    let bytes = rest.as_bytes();
    while bytes[end] != b'"' {
        end += if bytes[end] == b'\\' { 2 } else { 1 };
    }
    Some(&rest[..end])
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out + "\""
}

fn emit(line: &str) {
    println!("{line}");
    std::io::stdout().flush().unwrap();
}

fn read() -> String {
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).unwrap();
    line
}

/// Kotoyose の MCP の道具を呼び、結果の本文を返す。
fn call(url: &str, authorization: &str, tool: &str, arguments: &str) -> String {
    let address = url.strip_prefix("http://").unwrap();
    let (address, path) = address.split_once('/').unwrap();
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
    );
    let mut stream = TcpStream::connect(address).unwrap();
    write!(
        stream,
        "POST /{path} HTTP/1.0\r\nHost: {address}\r\nAuthorization: {authorization}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    field(&response, "text")
        .unwrap_or(&response)
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
}

fn claude(args: &[String]) {
    if args.first().is_some_and(|arg| arg == "--version") {
        println!("9.9.9 (Claude Code)");
        return;
    }
    let start = read();
    emit(&format!(
        r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"{}","response":{{}}}}}}"#,
        field(&start, "request_id").unwrap()
    ));
    let user = read();
    emit(r#"{"type":"system","subtype":"init","session_id":"fake-session"}"#);
    let mut answer = format!("cwd={}", env::current_dir().unwrap().display());
    // 「run:」は終わりまで待ち、「cancel:」は取り消し、「leave:」は動かしたまま turn を終える。
    let order = ["run", "cancel", "leave"]
        .into_iter()
        .find_map(|order| Some((order, user.find(&format!("{order}:"))?)));
    if let Some((order, at)) = order {
        let script = user[at + order.len() + 1..].split('"').next().unwrap();
        // 本物の CLI と同じく、道具を使う前に Host へ許可を求める。
        emit(&format!(
            r#"{{"type":"control_request","request_id":"ask","request":{{"subtype":"can_use_tool","tool_use_id":"tool-1","tool_name":"mcp__kotoyose__start_command","input":{{"command":"{script}"}}}}}}"#
        ));
        let allowed = read().contains(r#""behavior":"allow""#);
        let config = std::fs::read_to_string(after(args, "--mcp-config").expect("--mcp-config"))
            .expect("mcp config");
        let url = field(&config, "url").unwrap_or_else(|| panic!("no url in {config}"));
        let authorization = field(&config, "Authorization").expect("Authorization");
        // 断られても道具を呼ぶ。承認の札が無いので、サーバーが断る。
        let started = call(url, authorization, "start_command", &format!("{{\"command\":\"{script}\"}}"));
        if order == "cancel" {
            let id = field(&started, "command_id").expect("command_id");
            std::thread::sleep(Duration::from_secs(1));
            call(url, authorization, "cancel_command", &format!("{{\"command_id\":\"{id}\"}}"));
        }
        answer = match field(&started, "command_id").filter(|_| order != "leave") {
            _ if !allowed => format!("denied: {started}"),
            Some(id) => call(
                url,
                authorization,
                "command_status",
                &format!("{{\"command_id\":\"{id}\",\"wait_seconds\":20}}"),
            ),
            None => started,
        };
    }
    emit(&format!(
        r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":{}}}]}}}}"#,
        quoted(&answer)
    ));
    emit(&format!(
        r#"{{"type":"result","is_error":false,"result":{},"session_id":"fake-session","usage":{{"input_tokens":1,"output_tokens":1}}}}"#,
        quoted(&answer)
    ));
}
