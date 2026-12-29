//! タスクバー右端に常駐するアプリの共通部品。Host の見張り役 (`host-app`) と Child (`child-app`) が使う。
pub mod mark;
#[cfg(windows)]
pub mod windows;
