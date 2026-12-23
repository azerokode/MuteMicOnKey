//! exe에 아이콘을 넣는다.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    winresource::WindowsResource::new()
        .set_icon_with_id("assets/icon.ico", "1") // icon::RESOURCE_ID
        .compile()
        .expect("아이콘 리소스 컴파일 실패");
}
