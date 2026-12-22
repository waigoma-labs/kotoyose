//! `chrome.webview.postMessageWithAdditionalObjects` の受け口。wry の ipc は文字列しか扱わないので、
//! WebView2 の `WebMessageReceived` を直接足す。
//!
//! 文字列のメッセージは wry の ipc が処理するので、ここでは読み飛ばす。オブジェクトのメッセージは、wry の
//! 受け口が文字列を取れずに抜ける。どちらも二重には処理しない。

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, ContentLoadingEventHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2File, ICoreWebView2WebMessageReceivedEventArgs,
        ICoreWebView2WebMessageReceivedEventArgs2,
    },
    WebMessageReceivedEventHandler, take_pwstr,
};
use windows_core::{HSTRING, Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

use crate::{
    inbox,
    ipc::Mode,
    place::{self, Jobs, Refusal, Report},
};

/// 受け口を登録して、次に読み込むページから `kotoyoseDesktop.files` を true にする。
/// 最初のページを読み込む前に呼ぶ。失敗したら目印は付かず、ページは Host 経由で送る。
pub(crate) fn register(
    webview: &WebView,
    mode: Rc<RefCell<Mode>>,
    jobs: Jobs,
    root: Option<PathBuf>,
    report: impl Fn(Report) + Clone + Send + 'static,
) -> Result<(), Box<dyn std::error::Error>> {
    let core = webview.webview();
    let mut token = 0i64;

    // 新しいページを読み込み始めたら、前のページの複写を止める (同じページ内の移動では呼ばれない)。
    let navigated = ContentLoadingEventHandler::create(Box::new({
        let jobs = jobs.clone();
        move |_, _| {
            jobs.cancel_all();
            Ok(())
        }
    }));
    unsafe { core.add_ContentLoading(&navigated, &mut token)? };

    let received = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut text = PWSTR::null();
        if unsafe { args.TryGetWebMessageAsString(&mut text) }.is_ok() {
            drop(take_pwstr(text));
            return Ok(());
        }
        // 送り元を先に確かめ、受け付けない出どころの本文と添付は読まない。
        let mut uri = PWSTR::null();
        unsafe { args.Source(&mut uri)? };
        if !place::accepts_page(&mode.borrow(), &take_pwstr(uri)) {
            return Ok(());
        }
        let mut json = PWSTR::null();
        unsafe { args.WebMessageAsJson(&mut json)? };
        let Some(id) = place::parse_request(&take_pwstr(json)) else {
            return Ok(());
        };
        let source = attached_path(&args)
            .ok_or(Refusal::NoFile)
            .and_then(|path| place::check_source_path(&path).map(|()| PathBuf::from(path)));
        inbox::submit(&jobs, root.clone(), id, source, report.clone());
        Ok(())
    }));
    unsafe { core.add_WebMessageReceived(&received, &mut token)? };

    add_script(&core, place::FILES_MARK_SCRIPT)
}

/// 添付がちょうど 1 件の `File` なら、そのパス。ディスク上に無い `File` (`new File()`) のパスは空になる。
fn attached_path(args: &ICoreWebView2WebMessageReceivedEventArgs) -> Option<String> {
    let objects = unsafe {
        args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>()
            .ok()?
            .AdditionalObjects()
            .ok()?
    };
    let mut count = 0;
    unsafe { objects.Count(&mut count).ok()? };
    if count != 1 {
        return None;
    }
    let file: ICoreWebView2File = unsafe { objects.GetValueAtIndex(0).ok()?.cast().ok()? };
    let mut path = PWSTR::null();
    unsafe { file.Path(&mut path).ok()? };
    Some(take_pwstr(path))
}

fn add_script(core: &ICoreWebView2, script: &str) -> Result<(), Box<dyn std::error::Error>> {
    let core = core.clone();
    let script = HSTRING::from(script);
    AddScriptToExecuteOnDocumentCreatedCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            core.AddScriptToExecuteOnDocumentCreated(&script, &handler)
                .map_err(Into::into)
        }),
        Box::new(|result, _| result),
    )?;
    Ok(())
}
