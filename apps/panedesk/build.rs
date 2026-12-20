fn main() {
    // 仅在 Windows 目标平台编译并嵌入应用图标与版本信息资源
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        let mut res = winresource::WindowsResource::new();
        // 显式指定整数资源 ID 为 1，确保资源管理器与 LoadImageW(MAKEINTRESOURCEW(1)) 一致命中
        res.set_icon_with_id("assets/icon.ico", "1")
            .set("ProductName", "PaneDesk")
            .set("FileDescription", "PaneDesk 桌面分区整理")
            .set("OriginalFilename", "panedesk.exe")
            .set("InternalName", "panedesk");
        res.compile().expect("编译 Windows 图标与版本资源失败");
    }
}
