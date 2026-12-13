fn main() {
    println!("cargo:rerun-if-changed=assets/rboot.rc");
    println!("cargo:rerun-if-changed=assets/rboot.ico");
    println!("cargo:rerun-if-changed=build.rs");
    // 仅 Windows：把图标与版本信息编进 exe（gpui 自己的资源只含 manifest，ID 不冲突）
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/rboot.rc", embed_resource::NONE).manifest_required().expect("embed icon resource");
    }
}
