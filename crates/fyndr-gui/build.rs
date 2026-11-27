fn main() {
    println!("cargo:rerun-if-changed=fyndr.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("fyndr.ico");
        res.set("ProductName", "Fyndr");
        res.set("FileDescription", "Fyndr - instant file search");
        if let Err(e) = res.compile() {
            panic!("failed to embed Windows icon resource: {e}");
        }
    }
}
