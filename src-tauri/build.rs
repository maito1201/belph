fn main() {
    // generate_context! が埋め込むアイコンを差し替えたら再ビルドする（tauri-build は icons を監視しない）
    println!("cargo:rerun-if-changed=icons");
    tauri_build::build()
}
