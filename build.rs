fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "TeXIDE");
        res.set(
            "FileDescription",
            "TeXIDE — Offline 3-in-1 LaTeX Editor, HiDPI PDF Viewer & PDF Converter",
        );
        if let Err(err) = res.compile() {
            println!("cargo:warning=winresource failed to embed icon: {err}");
        }
    }
}
