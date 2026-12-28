//! 実行ファイルに、アイコン・マニフェスト・バージョンの情報を入れる。

fn main() {
    println!("cargo::rerun-if-changed=packaging");
    println!("cargo::rerun-if-env-changed=KENBUN_PUBLIC_KEY");
    let for_windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    // リソースのコンパイラーは Windows にだけある。ほかの OS では、型の検査だけに使う
    if for_windows && cfg!(windows) {
        let mut resource = winresource::WindowsResource::new();
        resource.set("ProductName", "Kenbun").set("FileDescription", "Kenbun");
        resource.set_icon("packaging/kenbun.ico").set_manifest_file("packaging/kenbun.manifest");
        resource.compile().expect("アイコンとマニフェストを入れられません");
    }
}
