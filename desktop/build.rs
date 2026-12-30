use std::{collections::HashMap, env, fs};

fn main() {
    println!("cargo:rerun-if-env-changed=BRAND");
    let slug = env::var("BRAND").unwrap_or_else(|_| "audioahoy".into());
    assert!(slug.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    let dir = format!("../brands/{slug}");
    println!("cargo:rerun-if-changed={dir}");
    let file = fs::read_to_string(format!("{dir}/brand.properties")).expect("unknown BRAND");
    let b: HashMap<_, _> = file.lines().filter_map(|line| line.split_once('=')).collect();
    println!("cargo:rustc-env=BRAND_SLUG={slug}");
    println!("cargo:rustc-env=BRAND_NAME={}", b["name"]);
    println!("cargo:rustc-env=BRAND_LOCALE={}", b["locale"]);
    let mut palette = String::new();
    for (key, name) in [("background","BG"), ("card","CARD"), ("field","FIELD"), ("muted","DIM"), ("accent","LAMP")] {
        let [_, r, g, blue] = u32::from_str_radix(b[key], 16).unwrap().to_be_bytes();
        palette.push_str(&format!("const {name}: Color32 = Color32::from_rgb({r},{g},{blue});\n"));
    }
    fs::write(format!("{}/palette.rs", env::var("OUT_DIR").unwrap()), palette).unwrap();
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon(&format!("{dir}/icon.ico"))
        .set("ProductName", b["name"])
        .set("FileDescription", b["name"])
        .compile()
        .expect("embedding the icon");
}
