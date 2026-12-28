//! Decode the uncompressed CF_DIB clipboard layout without passing unchecked
//! dimensions or pointers to GDI. The worker encodes the resulting RGB as PNG.
use std::io;
fn pixels(data: &[u8]) -> io::Result<(u32, u32, Vec<u8>)> {
    let invalid = || io::Error::other("不支持的剪贴板图片格式");
    if data.len() < 40 {
        return Err(invalid());
    }
    let int = |i| i32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let head = int(0);
    let w = int(4);
    let h = int(8);
    let bpp = u16::from_le_bytes([data[14], data[15]]);
    if !matches!(head, 40 | 108 | 124)
        || w <= 0
        || h == 0
        || int(16) != 0
        || int(32) != 0
        || data[12..14] != [1, 0]
        || !matches!(bpp, 24 | 32)
    {
        return Err(invalid());
    }
    let width = w as usize;
    let height = h.unsigned_abs() as usize;
    if width * height > 40_000_000 {
        return Err(invalid());
    }
    let pixel = (bpp / 8) as usize;
    let stride = (width * pixel + 3) & !3;
    let start = head as usize;
    let src = data
        .get(start..start + stride * height)
        .ok_or_else(invalid)?;
    let mut rgb = Vec::with_capacity(width * height * 3);
    for row in 0..height {
        let at = if h < 0 { row } else { height - row - 1 } * stride;
        for p in src[at..at + width * pixel].chunks_exact(pixel) {
            rgb.extend_from_slice(&[p[2], p[1], p[0]])
        }
    }
    Ok((width as u32, height as u32, rgb))
}
#[cfg(windows)]
pub fn png(data: &[u8]) -> io::Result<Vec<u8>> {
    let (w, h, rgb) = pixels(data)?;
    let mut output = vec![];
    {
        let mut encoder = png::Encoder::new(&mut output, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(io::Error::other)?;
        writer.write_image_data(&rgb).map_err(io::Error::other)?;
        writer.finish().map_err(io::Error::other)?;
    }
    Ok(output)
}
#[test]
fn clipboard_orientation_and_padding() {
    let mut dib = vec![0; 40];
    dib[0] = 40;
    dib[4] = 1;
    dib[8] = 2;
    dib[12] = 1;
    dib[14] = 24;
    dib.extend([1, 2, 3, 0, 4, 5, 6, 0]);
    assert_eq!(pixels(&dib).unwrap().2, [6, 5, 4, 3, 2, 1]);
    dib[8..12].copy_from_slice(&(-2i32).to_le_bytes());
    dib[14] = 32;
    assert_eq!(pixels(&dib).unwrap().2, [3, 2, 1, 6, 5, 4]);
    assert!(pixels(&dib[..47]).is_err());
    dib[4..8].copy_from_slice(&i32::MAX.to_le_bytes());
    assert!(pixels(&dib).is_err())
}
