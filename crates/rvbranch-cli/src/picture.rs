//! Screens as image files.

use rvbranch::Screen;

pub fn png(screen: &Screen) -> Vec<u8> {
    let mut file = vec![];
    let mut encoder = png::Encoder::new(&mut file, screen.width, screen.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let pixels = screen
        .pixels
        .iter()
        .flat_map(|p| p.to_be_bytes()[1..].to_vec());
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&pixels.collect::<Vec<_>>()))
        .expect("the picture has as many pixels as its size says, and memory can be written");
    file
}
