//! Windows のプロパティストア: Start メニューのショートカットの AUMID と、窓の「ピン留めの開き先」。
//!
//! Windows のトーストは、process の AUMID と同じ `System.AppUserModel.ID` を持つ Start メニューのショートカットが
//! 無いと表示されない (失敗の通知も来ない)。窓のピン留めも、その値が同じショートカットを使う。

use std::{
    mem::ManuallyDrop,
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::{HWND, PROPERTYKEY},
        Storage::EnhancedStorage::{
            PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
            PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, IPersistFile, STGM_READ, STGM_READWRITE,
                StructuredStorage::{PROPVARIANT, PropVariantClear, PropVariantToString},
            },
            Variant::VT_LPWSTR,
        },
        UI::Shell::{
            FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT,
            PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
            SHGetKnownFolderPath, ShellLink,
        },
    },
    core::{Interface, PCWSTR, PWSTR},
};

use crate::shell::{APP_USER_MODEL_ID, wide};

/// インストーラーが作る Start メニューのショートカットの名前。
const SHORTCUT: &str = "Kotoyose.lnk";

fn set_string(store: &IPropertyStore, key: &PROPERTYKEY, value: &str) -> windows::core::Result<()> {
    let mut buffer = wide(value);
    // `buffer` を指すだけの値。`PROPVARIANT` は落とすと中の文字列も解放するので、落とさない (解放が二重になり、
    // Windows が何も記録せずに process を止める)。`SetValue` は中身を写す。
    let mut variant = ManuallyDrop::new(PROPVARIANT::default());
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_LPWSTR;
        inner.Anonymous.pwszVal = PWSTR(buffer.as_mut_ptr());
        store.SetValue(key, &*variant)
    }
}

/// Start メニューの `Kotoyose.lnk` が AUMID を持つことを確かめ、無ければ付ける。
///
/// インストーラーが付けるが、付けられなかった場合 (補助の exe が止められたなど) の予備。ショートカットが無い
/// (インストーラーで入れていない) ならエラーで、トーストは使わない。
pub fn ensure_shortcut_aumid() -> Result<(), String> {
    // 起動の早い段階で呼ぶので、COM はここで用意する (済んでいれば何も起きない)。
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let path = start_menu_shortcut().map_err(|error| format!("Start menu folder: {error}"))?;
    if !path.is_file() {
        return Err("there is no Start menu shortcut".into());
    }
    let has_id =
        |path: &Path| shortcut_aumid(path).is_ok_and(|id| id.as_deref() == Some(APP_USER_MODEL_ID));
    if has_id(&path) {
        return Ok(());
    }
    write_shortcut_aumid(&path).map_err(|error| format!("cannot tag the shortcut: {error}"))?;
    if has_id(&path) {
        Ok(())
    } else {
        Err("the Start menu shortcut has no AppUserModelID".into())
    }
}

fn start_menu_shortcut() -> windows::core::Result<PathBuf> {
    unsafe {
        let folder = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)?;
        let path = PathBuf::from(String::from_utf16_lossy(folder.as_wide()));
        CoTaskMemFree(Some(folder.0.cast()));
        Ok(path.join(SHORTCUT))
    }
}

fn load_shortcut(
    path: &Path,
    mode: windows::Win32::System::Com::STGM,
) -> windows::core::Result<(IShellLinkW, IPersistFile, Vec<u16>)> {
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)? };
    let file: IPersistFile = link.cast()?;
    let path = wide(&path.to_string_lossy());
    unsafe { file.Load(PCWSTR(path.as_ptr()), mode)? };
    Ok((link, file, path))
}

fn shortcut_aumid(path: &Path) -> windows::core::Result<Option<String>> {
    let (link, _file, _) = load_shortcut(path, STGM_READ)?;
    let store: IPropertyStore = link.cast()?;
    let mut value = unsafe { store.GetValue(&PKEY_AppUserModel_ID)? };
    let mut buffer = [0u16; 256];
    let text = unsafe { PropVariantToString(&value, &mut buffer) };
    let _ = unsafe { PropVariantClear(&mut value) };
    Ok(text.ok().map(|()| {
        let end = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    }))
}

fn write_shortcut_aumid(path: &Path) -> windows::core::Result<()> {
    let (link, file, path) = load_shortcut(path, STGM_READWRITE)?;
    let store: IPropertyStore = link.cast()?;
    set_string(&store, &PKEY_AppUserModel_ID, APP_USER_MODEL_ID)?;
    unsafe {
        store.Commit()?;
        file.Save(PCWSTR(path.as_ptr()), true)
    }
}

fn window_store(hwnd: isize) -> windows::core::Result<IPropertyStore> {
    unsafe { SHGetPropertyStoreForWindow(HWND(hwnd as *mut _)) }
}

/// 動いている窓をピン留めしたときに、版ごとのフォルダの exe ではなく起動 exe が固定されるようにする。
pub fn set_relaunch(hwnd: isize, launcher: &Path) -> windows::core::Result<()> {
    let store = window_store(hwnd)?;
    let launcher = launcher.to_string_lossy();
    set_string(
        &store,
        &PKEY_AppUserModel_RelaunchCommand,
        &format!("\"{launcher}\""),
    )?;
    set_string(
        &store,
        &PKEY_AppUserModel_RelaunchDisplayNameResource,
        "Kotoyose",
    )?;
    set_string(
        &store,
        &PKEY_AppUserModel_RelaunchIconResource,
        &format!("{launcher},0"),
    )?;
    // ID は最後に付ける (付いた時点で、タスクバーが上の値を読む)。
    set_string(&store, &PKEY_AppUserModel_ID, APP_USER_MODEL_ID)
}

/// 窓を閉じる前に外す (窓のプロパティは、閉じる前に消すことになっている)。
pub fn clear_relaunch(hwnd: isize) {
    let Ok(store) = window_store(hwnd) else {
        return;
    };
    let empty = PROPVARIANT::default();
    for key in [
        &PKEY_AppUserModel_ID,
        &PKEY_AppUserModel_RelaunchCommand,
        &PKEY_AppUserModel_RelaunchDisplayNameResource,
        &PKEY_AppUserModel_RelaunchIconResource,
    ] {
        let _ = unsafe { store.SetValue(key, &empty) };
    }
}
