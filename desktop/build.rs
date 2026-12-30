fn main() {
    // Icon and version details for the Windows executable.
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("icon.ico")
        .set("ProductName", "SoundFerry")
        .set("FileDescription", "SoundFerry")
        .compile()
        .expect("embedding the icon");
}
