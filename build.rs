// Give the Windows .exe a real identity: the app icon (so Explorer shows the logo,
// not a blank generic icon) and version info (so Windows and its SmartScreen prompt
// show "Window Share", not a nameless file). Both are what make an unsigned build look
// trustworthy instead of suspicious.
fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("FileDescription", "Window Share — share one window with a friend");
        res.set("ProductName", "Window Share");
        res.set("CompanyName", "emburwastaken");
        res.set("LegalCopyright", "MIT License — open source");
        res.set("OriginalFilename", "window-share.exe");
        res.compile().expect("embed Windows resources");
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
}
