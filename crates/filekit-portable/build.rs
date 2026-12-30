fn main() {
    #[cfg(windows)]
    {
        let icon = std::path::Path::new("../../app/src-tauri/icons/icon.ico");
        println!("cargo:rerun-if-changed={}", icon.display());
        let mut res = tauri_winres::WindowsResource::new();
        if icon.is_file() {
            res.set_icon(&icon.to_string_lossy());
        }
        res.set("ProductName", "FileKit");
        res.set("FileDescription", "FileKit 便携单文件版");
        res.set("CompanyName", "LuneInk");
        res.set("LegalCopyright", "Copyright (c) LuneInk");
        if let Err(err) = res.compile() {
            println!("cargo:warning=failed to embed portable Windows resources: {err}");
        }
    }
}
