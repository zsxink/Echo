//! Offline maintenance. No network, app database or automatic root discovery.
use echo_core::infrastructure::filesystem::{
    control_plane::ReceiptMode, RootControlPlane, RootRegistry,
};
use echo_core::LibraryRootId;
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(
        args.next()
            .ok_or("用法：operation_receipts 音乐库根目录 [--preview|--apply|--restore]")?,
    );
    let mode = match args.next() {
        None => ReceiptMode::Preview,
        Some(arg) if arg == "--preview" => ReceiptMode::Preview,
        Some(arg) if arg == "--apply" => ReceiptMode::Compress,
        Some(arg) if arg == "--restore" => ReceiptMode::Restore,
        _ => return Err("仅支持 --preview、--apply 或 --restore".into()),
    };
    if args.next().is_some() {
        return Err("参数过多".into());
    }
    let registry = RootRegistry::new();
    let id = LibraryRootId::new();
    registry.register(id, std::path::absolute(path)?);
    let plane = RootControlPlane::new(registry);
    let action = match mode {
        ReceiptMode::Preview => "只读预览",
        ReceiptMode::Compress => "压缩并启用 v4",
        ReceiptMode::Restore => "还原至 v3",
    };
    eprintln!("{action}，正在核对目录检查点和操作回执…");
    let report = plane.maintain_receipts(id, mode)?;
    println!(
        "{action}完成。共 {} 份，涉及 {} 份，逻辑大小 {} → {} 字节，原文合计 {} 字节。",
        report.inspected,
        report.changed,
        report.before_bytes,
        report.after_bytes,
        report.original_bytes
    );
    Ok(())
}
