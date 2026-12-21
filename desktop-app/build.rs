use std::env;

/// 実行ファイルに、エクスプローラーやタスクバーで見えるアイコンと製品名を埋め込む。
/// アイコンは Child と同じもの (`child-app/installer/kotoyose.ico`)。窓のアイコンにも同じ資源 (番号 1) を使う。
fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = "../child-app/installer/kotoyose.ico";
    println!("cargo:rerun-if-changed={icon}");
    println!("cargo:rerun-if-changed=build.rs");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon(icon)
        .set("ProductName", "Kotoyose")
        .set("FileDescription", "Kotoyose");
    if let Err(error) = resource.compile() {
        println!("cargo:warning=cannot embed the application icon: {error}");
    }
}
