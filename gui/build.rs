fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        // resource 1 is the icon gpui gives its windows
        res.set_icon_with_id("assets/icon.ico", "1");
        res.compile().expect("the icon is built into the program");
    }
}
