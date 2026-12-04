//! Compare the Yugo style with Blender's own compositor.
//!
//! 1. `fx-blender-compare export <dir>`: draws the synthetic toon character
//!    at 1920x1080 and writes its inputs (colour, mask, part ID, depth, AO)
//!    and fx's styled HDR output for every configuration as raw little-endian
//!    f32 files (rows top first): `in_*.f32`, `fx_<config>.f32`.
//! 2. A Blender script (see README) feeds the same inputs into Yugo's
//!    `preset.blend` compositor and writes `blender_<config>.f32`.
//! 3. `fx-blender-compare compare <dir>` measures the differences and writes
//!    the report and images to `target/verify/blender-compare/`.
//!
//! No window is opened.

use fx::pattern::{CHARACTER_FORMATS, CharacterPattern};
use fx::util::{Headless, write_png};
use fx::{Inputs, PostFx, Settings};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;

/// Configurations: name, and which Yugo effects are on.
const EFFECTS: [&str; 9] = [
    "sep_shadow",
    "sep_rim",
    "ao",
    "scene_blend",
    "tint",
    "rim_light",
    "drop_shadow",
    "dark_halo",
    "light_halo",
];

fn configs() -> Vec<(String, Vec<&'static str>)> {
    let mut out = vec![("off".to_string(), vec![])];
    for (i, e) in EFFECTS.iter().enumerate() {
        out.push((format!("{}_{e}", i + 1), vec![*e]));
    }
    out.push(("all".to_string(), EFFECTS.to_vec()));
    out
}

fn settings_for(effects: &[&str]) -> Settings {
    let mut s = Settings::yugo_preset();
    for effect in EFFECTS {
        s.set(&format!("yugo_style_post.{effect}"), f64::from(u8::from(effects.contains(&effect))));
    }
    s
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((bits >> 10) & 0x1f);
    let frac = f32::from(bits & 0x3ff);
    sign * match exp {
        0 => frac * 2f32.powi(-24),
        31 => f32::INFINITY,
        _ => (1.0 + frac / 1024.0) * 2f32.powi(exp - 15),
    }
}

fn halves(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|b| f16_to_f32(u16::from_le_bytes([b[0], b[1]])))
        .collect()
}

fn write_f32(path: &Path, values: &[f32]) -> Result<(), String> {
    std::fs::write(path, bytemuck::cast_slice::<f32, u8>(values)).map_err(|e| format!("{}: {e}", path.display()))
}

fn read_f32(path: &Path) -> Result<Vec<f32>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect())
}

fn export(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let gpu = Headless::new()?;
    let errors = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = errors.clone();
    gpu.device.on_uncaptured_error(std::sync::Arc::new(move |e: wgpu::Error| {
        sink.lock().unwrap_or_else(|p| p.into_inner()).push(e.to_string());
    }));

    let textures = CHARACTER_FORMATS.map(|format| {
        gpu.texture(
            "character",
            WIDTH,
            HEIGHT,
            format,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        )
    });
    let views = textures.each_ref().map(|t| t.create_view(&Default::default()));
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    CharacterPattern::new(&gpu.device).draw(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        [&views[0], &views[1], &views[2], &views[3]],
        WIDTH,
        HEIGHT,
    );
    gpu.queue.submit([encoder.finish()]);

    let color = halves(&gpu.read_texture(&textures[0])?);
    let mask_id = gpu.read_texture(&textures[1])?;
    let depth: Vec<f32> = bytemuck::cast_slice::<u8, f32>(&gpu.read_texture(&textures[2])?).to_vec();
    let ao: Vec<f32> = gpu.read_texture(&textures[3])?.iter().map(|&v| f32::from(v) / 255.0).collect();
    let mask: Vec<f32> = mask_id.chunks_exact(4).map(|p| f32::from(p[3]) / 255.0).collect();
    let pick: Vec<f32> = mask_id
        .chunks_exact(4)
        .flat_map(|p| [f32::from(p[0]) / 255.0, f32::from(p[1]) / 255.0, f32::from(p[2]) / 255.0, 1.0])
        .collect();
    std::fs::write(dir.join("meta.txt"), format!("{WIDTH} {HEIGHT}\n")).map_err(|e| e.to_string())?;
    write_f32(&dir.join("in_color.f32"), &color)?;
    write_f32(&dir.join("in_mask.f32"), &mask)?;
    write_f32(&dir.join("in_pick.f32"), &pick)?;
    write_f32(&dir.join("in_depth.f32"), &depth)?;
    write_f32(&dir.join("in_ao.f32"), &ao)?;

    let mut post = PostFx::new(&gpu.device, wgpu::TextureFormat::Rgba8UnormSrgb);
    for (name, effects) in configs() {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let inputs = Inputs {
            color: &views[0],
            mask_id: Some(&views[1]),
            depth: Some(&views[2]),
            ao: Some(&views[3]),
            velocity: None,
            width: WIDTH,
            height: HEIGHT,
        };
        let settings = settings_for(&effects).clamped();
        post.encode_shaders(&gpu.device, &gpu.queue, &mut encoder, &inputs, &settings, None);
        gpu.queue.submit([encoder.finish()]);
        let texture = post.shader_output_texture(fx::yugo_style_post::ID).ok_or("no style output")?;
        let out = halves(&gpu.read_texture(texture)?);
        write_f32(&dir.join(format!("fx_{name}.f32")), &out)?;
        println!("exported fx_{name}");
    }
    let errors = errors.lock().unwrap_or_else(|p| p.into_inner());
    if !errors.is_empty() {
        return Err(format!("wgpu validation errors:\n{}", errors.join("\n")));
    }
    Ok(())
}

fn srgb8(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let e = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (e * 255.0).round() as u8
}

fn to_png(rgba: &[f32]) -> Vec<u8> {
    rgba.chunks_exact(4)
        .flat_map(|p| [srgb8(p[0]), srgb8(p[1]), srgb8(p[2]), 255])
        .collect()
}

#[derive(Default)]
struct Stats {
    /// Linear RGB, all pixels.
    mean: f64,
    max: f64,
    /// 8-bit sRGB steps, all pixels.
    mean8: f64,
    max8: u8,
    p99_8: u8,
    /// Pixels the effect changes (in either renderer) by > 1 step.
    affected: usize,
    /// Mean 8-bit error over affected pixels.
    mean8_affected: f64,
    /// Mean 8-bit change the effect makes in Blender, over affected pixels.
    effect8_affected: f64,
}

fn stats(fx: &[f32], blender: &[f32], fx_off: &[f32], blender_off: &[f32]) -> Stats {
    let mut s = Stats::default();
    let mut hist = [0usize; 256];
    let (mut sum_aff, mut sum_effect) = (0.0, 0.0);
    let n = fx.len() / 4;
    for i in 0..n {
        let mut px_err8 = 0u8;
        let mut changed = false;
        let mut effect8 = 0u8;
        for c in 0..3 {
            let (a, b) = (fx[i * 4 + c], blender[i * 4 + c]);
            let d = f64::from((a - b).abs());
            s.mean += d;
            s.max = s.max.max(d);
            let (a8, b8) = (srgb8(a), srgb8(b));
            px_err8 = px_err8.max(a8.abs_diff(b8));
            let fo = srgb8(fx_off[i * 4 + c]);
            let bo = srgb8(blender_off[i * 4 + c]);
            effect8 = effect8.max(b8.abs_diff(bo));
            changed |= a8.abs_diff(fo) > 1 || b8.abs_diff(bo) > 1;
        }
        s.mean8 += f64::from(px_err8);
        s.max8 = s.max8.max(px_err8);
        hist[px_err8 as usize] += 1;
        if changed {
            s.affected += 1;
            sum_aff += f64::from(px_err8);
            sum_effect += f64::from(effect8);
        }
    }
    s.mean /= (n * 3) as f64;
    s.mean8 /= n as f64;
    let mut seen = 0;
    for (v, count) in hist.iter().enumerate() {
        seen += count;
        if seen as f64 >= n as f64 * 0.99 {
            s.p99_8 = v as u8;
            break;
        }
    }
    if s.affected > 0 {
        s.mean8_affected = sum_aff / s.affected as f64;
        s.effect8_affected = sum_effect / s.affected as f64;
    }
    s
}

/// |fx - blender| in 8-bit sRGB steps, x8, as a heat image (black = equal).
fn diff_image(fx: &[f32], blender: &[f32]) -> Vec<u8> {
    fx.chunks_exact(4)
        .zip(blender.chunks_exact(4))
        .flat_map(|(a, b)| {
            let d = (0..3).map(|c| srgb8(a[c]).abs_diff(srgb8(b[c]))).max().unwrap_or(0);
            let v = (u32::from(d) * 8).min(255) as u8;
            // Black -> red -> yellow -> white.
            let r = (u32::from(v) * 3).min(255) as u8;
            let g = (u32::from(v).saturating_sub(85) * 3).min(255) as u8;
            let bl = (u32::from(v).saturating_sub(170) * 3).min(255) as u8;
            [r, g, bl, 255]
        })
        .collect()
}

/// `suffix` selects another Blender run (`blender_<config><suffix>.f32`,
/// for example `_cpu`); those only get a report, no images.
fn compare(dir: &Path, suffix: &str) -> Result<(), String> {
    let out_dir: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR")).join("target").join("verify").join("blender-compare");
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let fx_off = read_f32(&dir.join("fx_off.f32"))?;
    let blender_off = read_f32(&dir.join("blender_off.f32"))?;
    let mut report = String::new();
    writeln!(report, "| 設定 | 平均誤差（線性） | 最大誤差（線性） | 平均（8 位元階） | 99% 分位（階） | 最大（階） | 受影響像素 | 受影響區平均誤差（階） | Blender 效果平均強度（階） |").unwrap();
    writeln!(report, "|---|---|---|---|---|---|---|---|---|").unwrap();
    for (name, _) in configs() {
        let fx = read_f32(&dir.join(format!("fx_{name}.f32")))?;
        let blender = read_f32(&dir.join(format!("blender_{name}{suffix}.f32")))?;
        if fx.len() != blender.len() || fx.len() != (WIDTH * HEIGHT * 4) as usize {
            return Err(format!("{name}: size mismatch ({} vs {})", fx.len(), blender.len()));
        }
        let s = stats(&fx, &blender, &fx_off, &blender_off);
        writeln!(
            report,
            "| {name} | {:.5} | {:.4} | {:.3} | {} | {} | {} | {:.2} | {:.2} |",
            s.mean, s.max, s.mean8, s.p99_8, s.max8, s.affected, s.mean8_affected, s.effect8_affected
        )
        .unwrap();
        if suffix.is_empty() {
            write_png(&out_dir.join(format!("{name}_fx.png")), WIDTH, HEIGHT, &to_png(&fx))?;
            write_png(&out_dir.join(format!("{name}_blender.png")), WIDTH, HEIGHT, &to_png(&blender))?;
            write_png(&out_dir.join(format!("{name}_diff_x8.png")), WIDTH, HEIGHT, &diff_image(&fx, &blender))?;
        }
    }
    let text = format!(
        "# fx 與 Blender 合成的比對\n\n輸入：合成卡通角色 {WIDTH}×{HEIGHT}。誤差是 fx 風格輸出（色調映射前的線性 HDR）與 Blender `preset.blend` 合成結果的差，RGB 三通道；「階」是編碼成 8 位元 sRGB 後的差（每像素取三通道最大）。受影響像素：任一方的效果讓該像素變化超過 1 階。差異圖 `*_diff_x8.png` 把階數放大 8 倍（黑 = 相同，紅 → 黃 → 白 = 越大）。\n\n{report}"
    );
    std::fs::write(out_dir.join(format!("report{suffix}.md")), &text).map_err(|e| e.to_string())?;
    println!("{report}");
    println!("wrote {}", out_dir.display());
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let result = match (args.get(1).map(String::as_str), args.get(2)) {
        (Some("export"), Some(dir)) => export(Path::new(dir)),
        (Some("compare"), Some(dir)) => compare(Path::new(dir), args.get(3).map_or("", String::as_str)),
        _ => Err("usage: fx-blender-compare export <dir> | compare <dir> [suffix]".to_string()),
    };
    if let Err(error) = result {
        eprintln!("fx-blender-compare: {error}");
        std::process::exit(1);
    }
}
