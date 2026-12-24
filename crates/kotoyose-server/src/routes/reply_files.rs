//! 返答の中でファイルを見せる書き方を、Chat の agent に知らせる。
//! 画面は返答の `file:` の画像とリンクだけを読むので、知らせないと、agent が作った画像は利用者に見えない。
use super::{chat_headers::Delivery, chat_turn::TurnOrigin};
use kotoyose_domain::Driver;

/// 案内を付ける turn なら、その文面。
///
/// Chat の画面で読まれる turn だけに付ける。API (`Attached`) の返答と、親の agent が読む子の返答には要らない。
/// `openai` driver はファイルを作れず、作業フォルダが無い turn には画面が読める置き場所が無い。
pub(super) fn guidance(
    origin: &TurnOrigin,
    delivery: Delivery,
    driver: Driver,
    cwd: Option<&str>,
) -> Option<String> {
    let cwd = cwd.filter(|_| {
        delivery == Delivery::Detached
            && !origin.is_child()
            && origin.side().is_none()
            && driver != Driver::Openai
    })?;
    Some(format!(
        "# Showing files to the user\n\
         The user reads your replies in Kotoyose Chat. They cannot see an image that only you opened or that a tool returned; show it in the reply when it helps them.\n\
         - Image (PNG, JPEG, GIF or WebP, up to 20 MiB): `![short description](file:///absolute/path.png)` displays it in the reply.\n\
         - Any other file for the user: a Markdown link alone on its line, `[name](file:///absolute/path)`, is shown with a Download button.\n\
         - Write the absolute path with forward slashes and percent-encode spaces.\n\
         - Chat reads the file from disk when the reply is viewed, so it must be inside the working folder ({cwd}) and stay there. Files in a temporary folder cannot be shown.\n\
         - Unless the user wants the file somewhere else, save it in `.kotoyose/files/` in the working folder under a new name each time, and keep a `.gitignore` containing `*` in that folder."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_chat_turn_with_a_folder_and_tools_is_told_how_to_show_files() {
        let told = |delivery, driver, cwd| guidance(&TurnOrigin::Direct, delivery, driver, cwd);
        let text = told(Delivery::Detached, Driver::Claude, Some("/srv/work")).unwrap();
        assert!(text.contains("(/srv/work)") && text.contains("![short description](file:///"));
        assert!(told(Delivery::Attached, Driver::Claude, Some("/srv/work")).is_none());
        assert!(told(Delivery::Detached, Driver::Openai, Some("/srv/work")).is_none());
        assert!(told(Delivery::Detached, Driver::Claude, None).is_none());
    }
}
