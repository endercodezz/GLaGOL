//! Puts the icon and the version into the program file.

#[path = "src/ui/icon.rs"]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/ui/icon.rs");
    #[cfg(windows)]
    {
        let file = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("glagol.ico");
        std::fs::write(&file, ico(&[16, 20, 24, 32, 48, 64, 256])).unwrap();
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon(file.to_str().unwrap()).set("ProductName", "GLaGOL").set("FileDescription", "GLaGOL");
        resource.compile().unwrap();
    }
}

/// The ICO format: a list of pictures, each a bitmap of BGRA rows from the bottom up.
#[cfg_attr(not(windows), allow(dead_code))]
fn ico(sizes: &[u32]) -> Vec<u8> {
    let mut head = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut pictures = Vec::new();
    for &size in sizes {
        let start = pictures.len();
        for number in [40, size, size * 2] {
            pictures.extend(number.to_le_bytes());
        }
        pictures.extend([1, 0, 32, 0]);
        pictures.extend([0; 24]);
        for row in icon::pixels(size).chunks_exact(size as usize * 4).rev() {
            pictures.extend(row.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]));
        }
        // The old one-bit mask is empty: the transparency is in the pixels.
        pictures.extend(vec![0; (size.div_ceil(32) * 4 * size) as usize]);
        // 256 does not fit into a byte and is written as 0.
        head.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        head.extend(((pictures.len() - start) as u32).to_le_bytes());
        head.extend(((6 + 16 * sizes.len() + start) as u32).to_le_bytes());
    }
    head.extend(pictures);
    head
}
