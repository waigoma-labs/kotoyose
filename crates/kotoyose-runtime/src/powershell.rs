//! Windows でコマンドを動かす PowerShell に渡す引数。
/// Windows の `-EncodedCommand` に載せる base64 の長さの上限。コマンドライン全体の上限 (32767 文字) に、
/// 固定の引数 (約 110 文字) を足しても収まる値。UTF-16 にして base64 にした長さで測る (絵文字など
/// UTF-16 で 2 単位になる文字は、同じ文字数でも長くなる)。
const MAX_ENCODED: usize = 30_000;
/// 断るときに案内する、おおよその文字数の上限。
pub const ABOUT_MAX_CHARS: usize = MAX_ENCODED / 4 * 3 / 2 - 200;

/// PowerShell に渡す、命令を包んだ全体 (UTF-8 の出力にして、終了コードを呼び出し元へ伝える枠で包む)。
///
/// - 命令は新しい行から始め、末尾にも空行を置く (末尾のコメントや、行継続のバッククォートで終わる命令が、
///   終了コードの枠を巻き込まないように)。
/// - 終了コードは `$?` を先に見る。ネイティブコマンドが失敗して終わったときだけ、その終了コードを使い、
///   それ以外の失敗は 1。前に動かしたコマンドの古い `$LASTEXITCODE` を、成功した命令の終わりに使わない。
/// - 出力の文字コードは UTF-8。`[Console]::OutputEncoding` は、このコンソールの出力コードページ (`chcp 65001` 相当) も
///   変えるので、それに従うネイティブコマンドは UTF-8 で出す。従わないもの (OEM のコードページで出すもの) は、
///   文字化けしうる。
fn wrapped(script: &str) -> String {
    format!(
        "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [Console]::OutputEncoding; $ProgressPreference = 'SilentlyContinue'; $global:LASTEXITCODE = $null\n{script}\n\n$kotoyose_ok = $?; $kotoyose_code = $LASTEXITCODE\nif ($kotoyose_ok) {{ exit 0 }} elseif ($kotoyose_code) {{ exit $kotoyose_code }} else {{ exit 1 }}"
    )
}

/// `-EncodedCommand` の値 (UTF-16LE の base64)。引用符や改行を含んでも、コマンドラインの解釈に左右されない。
fn encoded(script: &str) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let utf16: Vec<u8> = wrapped(script)
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    STANDARD.encode(utf16)
}

/// コマンドラインに収まる長さか。
pub fn fits(script: &str) -> bool {
    let bytes = wrapped(script).encode_utf16().count() * 2;
    bytes.div_ceil(3) * 4 <= MAX_ENCODED
}

/// Windows の PowerShell に渡す引数。
pub fn arguments(script: &str) -> Vec<String> {
    vec![
        "-NoLogo".into(),
        "-NonInteractive".into(),
        "-NoProfile".into(),
        "-ExecutionPolicy".into(),
        "Bypass".into(),
        "-EncodedCommand".into(),
        encoded(script),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_gets_the_script_as_an_encoded_command_that_keeps_quotes_and_newlines() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let script = "Write-Output \"a 'b' `c\"\nGet-ChildItem | Select-Object -First 1 # comment";
        let args = arguments(script);
        assert_eq!(args[args.len() - 2], "-EncodedCommand");
        assert!(args.contains(&"-NonInteractive".to_owned()));
        let bytes = STANDARD.decode(args.last().unwrap()).unwrap();
        let text = String::from_utf16(
            &bytes
                .chunks(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        // 命令は新しい行から始まり、末尾のコメントが終了コードの枠を巻き込まない。
        assert!(text.contains(&format!("\n{script}\n\n$kotoyose_ok = $?")));
        assert!(text.contains("exit $kotoyose_code"));
        // 前の古い終了コードを使わないよう、先に空にする。
        assert!(text.contains("$global:LASTEXITCODE = $null"));
        assert!(text.contains("[Console]::OutputEncoding"));
    }

    /// 命令の長さは、UTF-16 にして base64 にした長さで測る。文字数だけでは、日本語などで超える。
    #[test]
    fn powershell_length_is_judged_on_the_encoded_command_line() {
        // 上限いっぱいの ASCII でも、コマンドライン全体が 32767 文字に収まる。
        let mut longest = "x".to_string();
        while fits(&format!("{longest}{longest}")) {
            longest = format!("{longest}{longest}");
        }
        while fits(&format!("{longest}x")) {
            longest.push('x');
        }
        assert!(encoded(&longest).len() <= MAX_ENCODED);
        assert!(encoded(&format!("{longest}x")).len() > MAX_ENCODED);
        let line = format!("powershell.exe {}", arguments(&longest).join(" "));
        assert!(line.len() < 32_767, "{}", line.len());
        assert!(!fits(&format!("{longest}x")));
        // 日本語などの BMP の文字は ASCII と同じ長さ (UTF-16 で 1 単位)。
        let chars = longest.chars().count();
        assert!(chars > 8000);
        assert!(fits(&"あ".repeat(chars)));
        assert!(!fits(&"あ".repeat(chars + 1)));
        // サロゲートペアの文字 (絵文字など) は 2 単位なので、文字数ではもっと早く上限に達する。
        assert!(!fits(&"😀".repeat(chars * 3 / 4)));
        assert!(fits(&"😀".repeat(chars / 2)));
    }

    /// 行継続のバッククォートで終わる命令や、末尾のコメントが、終了コードの枠の行と繋がらない。
    #[test]
    fn a_script_ending_in_a_backtick_does_not_join_the_exit_code_line() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        for script in [
            "Write-Output a `",
            "Write-Output a # note",
            "if ($true) { 1 }",
        ] {
            let bytes = STANDARD.decode(encoded(script)).unwrap();
            let text = String::from_utf16(
                &bytes
                    .chunks(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            // 末尾のバッククォートが改行を 1 つ打ち消しても、もう 1 つの改行で命令が終わる。
            assert!(
                text.contains(&format!("{script}\n\n$kotoyose_ok = $?")),
                "{text}"
            );
        }
    }
}
