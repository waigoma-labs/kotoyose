//! Windows の Host の見張り役。
//!
//! systemd の無い Windows で、その代わりをする: サインインで起動し、`kotoyose-server.exe` を窓を出さずに動かし、
//! 落ちたら起動し直し、更新が入ったら新しい版へ引き継ぐ。利用者とのやり取りはタスクバー右端のアイコンだけ。
//!
//! 判断 ([`settings`]・[`policy`]・[`install`]・[`log`]) は OS に依らず試験できる形にし、Windows の呼び出しは
//! [`app`] とその下に置く。
pub mod install;
pub mod log;
pub mod policy;
pub mod settings;

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
mod instance;
#[cfg(windows)]
mod registry;
#[cfg(windows)]
mod server;
#[cfg(windows)]
mod supervisor;
