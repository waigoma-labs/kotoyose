//! 利用者のホームと、Host の状態の置き場。OS ごとの違いはここだけに置く。
//!
//! - Unix: ホームは `HOME`、状態は `~/.local/share/kotoyose`。
//! - Windows: ホームは `USERPROFILE`、状態は `%LOCALAPPDATA%\kotoyose`。`HOME` は Windows の決まった変数ではなく、
//!   Git Bash などが別の形 (`/c/Users/me`) で入れることがあるので、ほかに無いときだけ使う。
use std::{ffi::OsString, path::PathBuf};

type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// 利用者のホーム。決められないときは `None`。
pub fn user_home() -> Option<PathBuf> {
    home_from(&|name| std::env::var_os(name), cfg!(windows))
}

/// Host の状態 (DB・鍵・受け取ったファイルなど) の置き場。決められないときは `None`。
pub fn state_dir() -> Option<PathBuf> {
    state_from(&|name| std::env::var_os(name), cfg!(windows))
}

/// `state_dir` の下の `name`。置き場を決められないときは、作業フォルダからの相対パスになる。
pub fn state_path(name: &str) -> PathBuf {
    state_dir()
        .unwrap_or_else(|| PathBuf::from(UNIX_STATE))
        .join(name)
}

const UNIX_STATE: &str = ".local/share/kotoyose";

fn nonempty(env: Env<'_>, name: &str) -> Option<PathBuf> {
    env(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn home_from(env: Env<'_>, windows: bool) -> Option<PathBuf> {
    if windows {
        nonempty(env, "USERPROFILE").or_else(|| nonempty(env, "HOME"))
    } else {
        nonempty(env, "HOME")
    }
}

fn state_from(env: Env<'_>, windows: bool) -> Option<PathBuf> {
    if windows {
        nonempty(env, "LOCALAPPDATA")
            .or_else(|| Some(home_from(env, true)?.join("AppData").join("Local")))
            .map(|local| local.join("kotoyose"))
    } else {
        home_from(env, false).map(|home| home.join(UNIX_STATE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(values: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).into())
        }
    }

    #[test]
    fn unix_uses_home_only() {
        let env = env(&[("HOME", "/srv/me"), ("USERPROFILE", "/other")]);
        assert_eq!(home_from(&env, false), Some("/srv/me".into()));
        assert_eq!(
            state_from(&env, false),
            Some("/srv/me/.local/share/kotoyose".into())
        );
    }

    #[test]
    fn windows_prefers_its_own_variables_over_home() {
        let all = env(&[
            ("HOME", "/c/Users/me"),
            ("USERPROFILE", "/users/me"),
            ("LOCALAPPDATA", "/local"),
        ]);
        assert_eq!(home_from(&all, true), Some("/users/me".into()));
        assert_eq!(state_from(&all, true), Some("/local/kotoyose".into()));
        let profile = env(&[("USERPROFILE", "/users/me"), ("LOCALAPPDATA", "")]);
        assert_eq!(
            state_from(&profile, true),
            Some("/users/me/AppData/Local/kotoyose".into())
        );
        assert_eq!(
            home_from(&env(&[("HOME", "/only")]), true),
            Some("/only".into())
        );
    }

    #[test]
    fn an_empty_or_missing_home_is_not_a_home() {
        for windows in [false, true] {
            assert_eq!(home_from(&env(&[]), windows), None);
            assert_eq!(state_from(&env(&[]), windows), None);
            assert_eq!(home_from(&env(&[("HOME", "")]), windows), None);
        }
    }
}
