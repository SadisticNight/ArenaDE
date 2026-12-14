#![forbid(unsafe_code)]
//! PNG process bridge for callers that cannot consume the Rust library directly.
use core_material::BlurTexture;
use tiny_skia::Pixmap;
pub fn run_main() {
    if let Err(e) = run() {
        eprintln!("rx-material: {e}");
        std::process::exit(1);
    }
}
fn run() -> Result<(), String> {
    let mut args = core_arena::applet_args();
    let (mut input, mut output, mut radius) = (None, None, 18u8);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input" => input = args.next(),
            "--output" => output = args.next(),
            "--radius" => {
                radius = args
                    .next()
                    .ok_or("missing radius")?
                    .parse::<u8>()
                    .map_err(|e| e.to_string())?
                    .min(48)
            }
            "--self-test" => {
                let p = Pixmap::new(1, 1).ok_or("allocation failed")?;
                BlurTexture::from_pixmap(&p, 18).ok_or("blur failed")?;
                println!("rx-material: self-test OK");
                return Ok(());
            }
            "--help" | "-h" => {
                println!("rx-material --input source.png --output material.png [--radius 0..48]\nBounded CPU blur texture, usable from any language via a subprocess.");
                return Ok(());
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let input = input.ok_or("missing --input")?;
    let output = output.ok_or("missing --output")?;
    use std::io::Read;
    let mut header = [0; 24];
    std::fs::File::open(&input)
        .map_err(|e| e.to_string())?
        .read_exact(&mut header)
        .map_err(|e| e.to_string())?;
    let w = u32::from_be_bytes(header[16..20].try_into().map_err(|_| "invalid width")?);
    let h = u32::from_be_bytes(header[20..24].try_into().map_err(|_| "invalid height")?);
    if &header[..8] != b"\x89PNG\r\n\x1a\n"
        || w == 0
        || h == 0
        || u64::from(w) * u64::from(h) > core_material::MAX_SOURCE_PIXELS
    {
        return Err("invalid or oversized PNG".into());
    }
    let source = Pixmap::load_png(input).map_err(|e| e.to_string())?;
    BlurTexture::from_pixmap(&source, radius)
        .ok_or("cannot prepare material")?
        .pixmap()
        .save_png(output)
        .map_err(|e| e.to_string())
}
