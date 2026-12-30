fn main() {
    println!("cargo:rerun-if-changed=assets/AppIcon.ico");
    println!("cargo:rerun-if-changed=assets/flowlocal.manifest");

    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut res = winresource::WindowsResource::new();
        if std::path::Path::new("assets/AppIcon.ico").exists() {
            res.set_icon("assets/AppIcon.ico");
        }
        res.set_manifest_file("assets/flowlocal.manifest");
        if let Err(err) = res.compile() {
            println!("cargo:warning=winresource compile skipped: {err}");
        }
    }
}
