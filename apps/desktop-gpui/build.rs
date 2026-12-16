fn main() {
    // Embed the application icon into the executable (explorer/taskbar).
    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("FileDescription", "MiConnectLite");
        res.set("ProductName", "MiConnectLite");
        res.set("InternalName", "MiConnectLite");
        res.set("OriginalFilename", "MiConnectLite.exe");
        res.compile().expect("failed to compile Windows resources");
    }
}
