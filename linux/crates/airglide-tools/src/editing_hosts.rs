//! `EditingHosts`: the shader document (SD-31) and the photo document (SD-64). Both render in
//! software, headless, the way the Windows port does: the shader preview draws the forms its
//! GLSL code describes, and photo layers are applied pixel by pixel in linear light. The vector
//! clock lives in `visual::vector`; the Mac Shortcuts host has no Linux counterpart.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use airglide_core::{UserIssue, re};
use image::{ImageFormat, RgbaImage};

use crate::movie::sanitize_title;
use crate::write_atomic;

fn png_bytes(image: &RgbaImage, failure: &str) -> Result<Vec<u8>, UserIssue> {
    let mut bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .map_err(|_| UserIssue::new(failure))?;
    Ok(bytes)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// The shader and photo part of `EditingTools.parseIntent` (sections 2 and 3, checked before the
/// clock). Undo in an active shader or photo editor is routed by the executor.
#[derive(Debug, Clone, PartialEq)]
pub enum HostIntent {
    ShaderOpen,
    ShaderPalette(ShaderPalette),
    ShaderAxes(Vec<ShaderAxis>),
    ShaderGrid(u32, u32),
    ShaderSave(Option<String>),
    ShaderVerify,
    /// The image path and an approved web editor to hand off to.
    PhotoOpen(PathBuf, Option<String>),
    PhotoBrighten,
    PhotoRefineOverexposure,
    PhotoSetLayerVisibility(String, bool),
    PhotoSave(Option<String>),
    PhotoVerify,
    Undo,
}

impl HostIntent {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let lower = trimmed.to_lowercase();
        // Casual questions and negated commands are no editing commands.
        if [
            "what is ",
            "how do ",
            "how does ",
            "why ",
            "explain ",
            "tell me about ",
        ]
        .iter()
        .any(|p| lower.starts_with(p))
        {
            return None;
        }
        let tokens: Vec<String> = re!(r#"[,!?."“”]"#)
            .replace_all(&lower, "")
            .split(' ')
            .map(str::to_string)
            .collect();
        if ["don't", "dont", "never", "not"]
            .iter()
            .any(|n| tokens.iter().any(|t| t == n))
        {
            return None;
        }
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        let suffix = || {
            [" as ", " named "].iter().find_map(|marker| {
                let at = lower.find(marker)? + marker.len();
                let value = trimmed[at..]
                    .trim_matches(|c: char| c.is_whitespace() || c.is_ascii_punctuation());
                (!value.is_empty()).then(|| value.to_string())
            })
        };

        // Photo editing (SD-64).
        if has(&["photo", "image", "online editor", "overexpos", "layer"]) {
            let path = re!(r#"(~?/[^\s"']+)"#).captures(trimmed).map(|c| {
                crate::expand_home(c[1].trim_end_matches(['.', ',', ';', '!', '?', '"', '\'']))
            });
            if let Some(path) = path
                && has(&["edit", "open", "photo", "image"])
            {
                let web =
                    has(&["online editor", "photopea"]).then(|| "https://www.photopea.com".into());
                return Some(Self::PhotoOpen(path, web));
            }
            if has(&["save photo", "save the photo", "export photo"]) {
                return Some(Self::PhotoSave(suffix()));
            }
            if has(&["verify photo", "reopen photo", "inspect photo"]) {
                return Some(Self::PhotoVerify);
            }
            if has(&[
                "overexpos",
                "too bright",
                "darken photo",
                "darken the photo",
                "reduce exposure",
            ]) {
                return Some(Self::PhotoRefineOverexposure);
            }
            if has(&[
                "brighten photo",
                "brighten the photo",
                "apply curves",
                "add curves layer",
            ]) {
                return Some(Self::PhotoBrighten);
            }
            for (prefix, visible) in [("hide layer ", false), ("show layer ", true)] {
                if lower.starts_with(prefix) {
                    return Some(Self::PhotoSetLayerVisibility(
                        trimmed[prefix.len()..].trim().to_string(),
                        visible,
                    ));
                }
            }
        }

        // Shader iteration (SD-31).
        if has(&[
            "shader",
            "rotate across",
            "two-by-two grid",
            "2x2 grid",
            "reds and blues",
        ]) {
            if lower.contains("open the shader")
                || lower == "open shader"
                || lower == "open shader tool"
            {
                return Some(Self::ShaderOpen);
            }
            if has(&["save shader", "save the shader"]) {
                return Some(Self::ShaderSave(suffix()));
            }
            if has(&["verify shader", "inspect shader"]) {
                return Some(Self::ShaderVerify);
            }
            if has(&["reds and blues", "red and blue"]) {
                return Some(Self::ShaderPalette(ShaderPalette::REDS_AND_BLUES));
            }
            if lower.contains("warm") && lower.contains("shader") {
                return Some(Self::ShaderPalette(ShaderPalette::WARM));
            }
            if lower.contains("cool") && lower.contains("shader") {
                return Some(Self::ShaderPalette(ShaderPalette::COOL));
            }
            if lower.contains("rotate across")
                || (lower.contains("rotate") && lower.contains("axes"))
            {
                return Some(Self::ShaderAxes(vec![
                    ShaderAxis::X,
                    ShaderAxis::Y,
                    ShaderAxis::Z,
                ]));
            }
            if has(&["two-by-two", "2x2", "two by two"]) {
                return Some(Self::ShaderGrid(2, 2));
            }
            if let Some(c) = re!(r"(\d)\s*(?:x|by)\s*(\d)").captures(&lower) {
                return Some(Self::ShaderGrid(c[1].parse().ok()?, c[2].parse().ok()?));
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------------------------
// SD-31: Shader code and live visual iteration
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderAxis {
    X,
    Y,
    Z,
}

impl ShaderAxis {
    fn raw(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Y => "y",
            Self::Z => "z",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShaderPalette {
    pub name: &'static str,
    pub primary: [f64; 3],
    pub secondary: [f64; 3],
}

impl ShaderPalette {
    pub const MONOCHROME: Self = Self {
        name: "monochrome",
        primary: [0.92, 0.92, 0.94],
        secondary: [0.32, 0.34, 0.38],
    };
    pub const REDS_AND_BLUES: Self = Self {
        name: "reds and blues",
        primary: [0.92, 0.22, 0.28],
        secondary: [0.18, 0.45, 0.96],
    };
    pub const WARM: Self = Self {
        name: "warm",
        primary: [0.96, 0.48, 0.18],
        secondary: [0.92, 0.78, 0.24],
    };
    pub const COOL: Self = Self {
        name: "cool",
        primary: [0.18, 0.72, 0.88],
        secondary: [0.28, 0.34, 0.92],
    };
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShaderState {
    pub name: String,
    pub palette: ShaderPalette,
    pub rotation_axes: Vec<ShaderAxis>,
    pub grid_columns: u32,
    pub grid_rows: u32,
    pub ring_count: u32,
    pub phase: f64,
}

impl Default for ShaderState {
    fn default() -> Self {
        Self {
            name: "StageShader".into(),
            palette: ShaderPalette::MONOCHROME,
            rotation_axes: vec![ShaderAxis::Z],
            grid_columns: 1,
            grid_rows: 1,
            ring_count: 4,
            phase: 0.35,
        }
    }
}

impl ShaderState {
    pub fn expected_form_count(&self) -> u32 {
        self.grid_columns * self.grid_rows
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShaderVerification {
    pub expected_form_count: u32,
    pub rendered_form_count: u32,
    pub grid_columns: u32,
    pub grid_rows: u32,
    pub rotation_axes: Vec<ShaderAxis>,
    pub palette_name: &'static str,
    pub code_matches_state: bool,
    pub is_saved: bool,
    pub saved_url: Option<PathBuf>,
}

impl ShaderVerification {
    pub fn summary(&self) -> String {
        let save = if self.is_saved { "saved" } else { "unsaved" };
        let axes: Vec<&str> = self.rotation_axes.iter().map(|a| a.raw()).collect();
        format!(
            "Shader {}x{} grid ({}/{} forms) · axes [{}] · palette {} · {save}",
            self.grid_columns,
            self.grid_rows,
            self.rendered_form_count,
            self.expected_form_count,
            axes.join(","),
            self.palette_name
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct ShaderDocument {
    pub state: ShaderState,
    history: Vec<ShaderState>,
    pub is_modified: bool,
    pub saved_url: Option<PathBuf>,
    pub last_preview_png: Option<Vec<u8>>,
}

impl ShaderDocument {
    pub fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn source_code(&self) -> String {
        let s = &self.state;
        let p = s.palette;
        let rot_x = if s.rotation_axes.contains(&ShaderAxis::X) {
            "cos(u_time * 0.9 + cellId.x)"
        } else {
            "1.0"
        };
        let rot_y = if s.rotation_axes.contains(&ShaderAxis::Y) {
            "sin(u_time * 0.7 + cellId.y)"
        } else {
            "0.0"
        };
        let rot_z = if s.rotation_axes.contains(&ShaderAxis::Z) {
            "u_time * 0.8 + dot(cellId, vec2(0.5, 0.7))"
        } else {
            "0.0"
        };
        let rgb = |c: [f64; 3]| format!("{:.2}, {:.2}, {:.2}", c[0], c[1], c[2]);
        [
            format!("// {} · palette: {}", s.name, p.name),
            "precision highp float;".into(),
            "uniform vec2 u_resolution;".into(),
            "uniform float u_time;".into(),
            String::new(),
            "mat2 rot2d(float a) {".into(),
            "    float c = cos(a), s = sin(a);".into(),
            "    return mat2(c, -s, s, c);".into(),
            "}".into(),
            String::new(),
            "void main() {".into(),
            format!(
                "    vec2 grid = vec2({}.0, {}.0);",
                s.grid_columns, s.grid_rows
            ),
            "    vec2 uv = gl_FragCoord.xy / u_resolution;".into(),
            "    vec2 cellId = floor(uv * grid);".into(),
            "    vec2 local = fract(uv * grid) * 2.0 - 1.0;".into(),
            format!("    float angleZ = {rot_z};"),
            "    local = rot2d(angleZ) * local;".into(),
            format!("    local.x *= {rot_x};"),
            format!("    local.y += {rot_y} * 0.15;"),
            format!(
                "    float rings = abs(sin(length(local) * {}.0 * 3.14159));",
                s.ring_count
            ),
            format!("    vec3 primary = vec3({});", rgb(p.primary)),
            format!("    vec3 secondary = vec3({});", rgb(p.secondary)),
            "    vec3 color = mix(secondary, primary, smoothstep(0.25, 0.85, rings));".into(),
            "    gl_FragColor = vec4(color, 1.0);".into(),
            "}".into(),
        ]
        .join("\n")
    }

    pub fn update(&mut self, mutate: impl FnOnce(&mut ShaderState)) -> Result<(), UserIssue> {
        let mut next = self.state.clone();
        mutate(&mut next);
        if !(1..=6).contains(&next.grid_columns) || !(1..=6).contains(&next.grid_rows) {
            return Err(UserIssue::new(
                "Shader grid dimensions must be between 1 and 6.",
            ));
        }
        if next.rotation_axes.is_empty() {
            return Err(UserIssue::new("Specify at least one rotation axis."));
        }
        self.history.push(std::mem::replace(&mut self.state, next));
        self.is_modified = true;
        self.render_preview(384, 384)?;
        Ok(())
    }

    pub fn undo(&mut self) -> Result<(), UserIssue> {
        self.state = self
            .history
            .pop()
            .ok_or_else(|| UserIssue::new("Nothing to undo in shader."))?;
        self.is_modified = true;
        self.render_preview(384, 384)?;
        Ok(())
    }

    /// Draws the forms the shader code describes: one set of rings per grid cell, turned and
    /// tilted by the chosen axes.
    pub fn render_preview(&mut self, width: u32, height: u32) -> Result<Vec<u8>, UserIssue> {
        if width == 0 || height == 0 {
            return Err(UserIssue::new("Could not allocate shader preview surface."));
        }
        let s = &self.state;
        let back = [0.05, 0.06, 0.08];
        let byte = |v: f64| (v * 255.0).round() as u8;
        let mut surface = RgbaImage::from_pixel(
            width,
            height,
            image::Rgba([byte(back[0]), byte(back[1]), byte(back[2]), 255]),
        );
        let cell_w = f64::from(width) / f64::from(s.grid_columns);
        let cell_h = f64::from(height) / f64::from(s.grid_rows);
        let p = s.palette;
        for row in 0..s.grid_rows {
            for col in 0..s.grid_columns {
                let cx = (f64::from(col) + 0.5) * cell_w;
                let cy = (f64::from(row) + 0.5) * cell_h;
                let radius = cell_w.min(cell_h) * 0.36;
                let index = f64::from(row * s.grid_columns + col);
                let tilt_x = if s.rotation_axes.contains(&ShaderAxis::X) {
                    (s.phase + index * 0.45).cos().abs().max(0.45)
                } else {
                    1.0
                };
                let tilt_y = if s.rotation_axes.contains(&ShaderAxis::Y) {
                    (s.phase * 1.3 + index * 0.55).cos().abs().max(0.45)
                } else {
                    1.0
                };
                let angle_z = if s.rotation_axes.contains(&ShaderAxis::Z) {
                    s.phase + index * 0.6
                } else {
                    0.0
                };
                let (sin, cos) = angle_z.sin_cos();
                let half = (radius * 0.12).max(2.0) / 2.0;
                let reach = (radius + half).ceil() as i64 + 1;
                let ys = (cy as i64 - reach).max(0)..(cy as i64 + reach + 1).min(i64::from(height));
                for y in ys {
                    let xs =
                        (cx as i64 - reach).max(0)..(cx as i64 + reach + 1).min(i64::from(width));
                    for x in xs {
                        // Undo the turn and the tilt to find where this pixel sits among the rings.
                        let dx = x as f64 + 0.5 - cx;
                        let dy = y as f64 + 0.5 - cy;
                        let lx = (dx * cos + dy * sin) / tilt_x;
                        let ly = (-dx * sin + dy * cos) / tilt_y;
                        let distance = (lx * lx + ly * ly).sqrt();
                        let ring = (0..s.ring_count).rev().find(|ring| {
                            let r = radius * f64::from(ring + 1) / f64::from(s.ring_count);
                            (distance - r).abs() <= half
                        });
                        if let Some(ring) = ring {
                            let ink = if ring % 2 == 0 {
                                p.primary
                            } else {
                                p.secondary
                            };
                            let pixel = surface.get_pixel_mut(x as u32, y as u32);
                            for c in 0..3 {
                                pixel[c] = byte(ink[c] * 0.95 + back[c] * 0.05);
                            }
                        }
                    }
                }
            }
        }
        let png = png_bytes(&surface, "Could not encode shader preview.")?;
        self.last_preview_png = Some(png.clone());
        Ok(png)
    }

    pub fn verify(&mut self) -> Result<ShaderVerification, UserIssue> {
        let png = match self.last_preview_png.clone() {
            Some(png) => png,
            None => self.render_preview(384, 384)?,
        };
        let image = image::load_from_memory_with_format(&png, ImageFormat::Png)
            .map_err(|_| UserIssue::new("Could not decode shader preview for verification."))?
            .to_rgba8();
        let (width, height) = image.dimensions();
        let s = &self.state;
        let (cell_w, cell_h) = (width / s.grid_columns, height / s.grid_rows);
        let mut occupied = 0;
        for row in 0..s.grid_rows {
            for col in 0..s.grid_columns {
                let (x0, y0) = (col * cell_w, row * cell_h);
                let mut lit = 0;
                for y in (y0..height.min(y0 + cell_h)).step_by(2) {
                    for x in (x0..width.min(x0 + cell_w)).step_by(2) {
                        let p = image.get_pixel(x, y);
                        if p[0].max(p[1]).max(p[2]) > 40 {
                            lit += 1;
                        }
                    }
                }
                if lit > 25 {
                    occupied += 1;
                }
            }
        }
        let code = self.source_code();
        let matches_grid = code.contains(&format!("vec2({}.0, {}.0)", s.grid_columns, s.grid_rows));
        let matches_axes = (!s.rotation_axes.contains(&ShaderAxis::X)
            || code.contains("cos(u_time"))
            && (!s.rotation_axes.contains(&ShaderAxis::Y) || code.contains("sin(u_time"));
        Ok(ShaderVerification {
            expected_form_count: s.expected_form_count(),
            rendered_form_count: occupied,
            grid_columns: s.grid_columns,
            grid_rows: s.grid_rows,
            rotation_axes: s.rotation_axes.clone(),
            palette_name: s.palette.name,
            code_matches_state: matches_grid && matches_axes,
            is_saved: !self.is_modified && self.saved_url.is_some(),
            saved_url: self.saved_url.clone(),
        })
    }

    pub fn save(
        &mut self,
        directory: &Path,
        name: Option<&str>,
    ) -> Result<(PathBuf, PathBuf), UserIssue> {
        std::fs::create_dir_all(directory)
            .map_err(|_| UserIssue::new(format!("Could not create {}.", directory.display())))?;
        let title = sanitize_title(name.unwrap_or(&self.state.name));
        let base = if title.is_empty() {
            "StageShader".to_string()
        } else {
            title
        };
        let shader = directory.join(format!("{base}.glsl"));
        let preview = directory.join(format!("{base}.png"));
        let png = match self.last_preview_png.clone() {
            Some(png) => png,
            None => self.render_preview(384, 384)?,
        };
        write_atomic(&shader, self.source_code().as_bytes())?;
        write_atomic(&preview, &png)?;
        self.saved_url = Some(shader.clone());
        self.is_modified = false;
        Ok((shader, preview))
    }
}

// ---------------------------------------------------------------------------------------------
// SD-64: Photo editing with adjustment layers
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneCurve(pub [f64; 5]);

impl ToneCurve {
    pub const NEUTRAL: Self = Self([0.0, 0.25, 0.50, 0.75, 1.0]);
    pub const BRIGHTEN_UNDEREXPOSED: Self = Self([0.04, 0.38, 0.66, 0.85, 0.98]);
    pub const REDUCE_OVEREXPOSURE: Self = Self([0.0, 0.18, 0.42, 0.68, 0.92]);

    /// The curve through the five points (Catmull-Rom), for an input between zero and one.
    pub fn at(&self, x: f64) -> f64 {
        let p = self.0;
        let t = x.clamp(0.0, 1.0) * 4.0;
        let i = (t as usize).min(3);
        let u = t - i as f64;
        let before = if i > 0 { p[i - 1] } else { 2.0 * p[0] - p[1] };
        let after = if i < 3 { p[i + 2] } else { 2.0 * p[4] - p[3] };
        let (a, b) = (p[i], p[i + 1]);
        0.5 * (2.0 * a
            + (b - before) * u
            + (2.0 * before - 5.0 * a + 4.0 * b - after) * u * u
            + (3.0 * a - before - 3.0 * b + after) * u * u * u)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AdjustmentLayerKind {
    Curves(ToneCurve),
    Exposure(f64),
    Saturation(f64),
    Contrast(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdjustmentLayer {
    pub name: String,
    pub kind: AdjustmentLayerKind,
    pub visible: bool,
    pub opacity: f64,
    pub has_mask: bool,
}

impl AdjustmentLayer {
    pub fn new(name: &str, kind: AdjustmentLayerKind) -> Self {
        Self {
            name: name.into(),
            kind,
            visible: true,
            opacity: 1.0,
            has_mask: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PhotoInspection {
    pub source_url: PathBuf,
    pub width: u32,
    pub height: u32,
    pub original_mean_luminance: f64,
    pub edited_mean_luminance: f64,
    pub clipped_highlight_ratio: f64,
    pub is_overexposed: bool,
    pub visible_layer_count: usize,
    pub total_layer_count: usize,
    pub is_modified: bool,
    pub saved_url: Option<PathBuf>,
}

impl PhotoInspection {
    pub fn summary(&self) -> String {
        let save = if self.is_modified {
            "unsaved"
        } else if self.saved_url.is_some() {
            "saved"
        } else {
            "unchanged"
        };
        let exposure = if self.is_overexposed {
            "overexposed warning"
        } else {
            "balanced exposure"
        };
        format!(
            "Photo {}x{} · layers {}/{} visible · luminance {:.2} -> {:.2} ({exposure}) · {save}",
            self.width,
            self.height,
            self.visible_layer_count,
            self.total_layer_count,
            self.original_mean_luminance,
            self.edited_mean_luminance
        )
    }
}

#[derive(Debug, Clone)]
pub struct PhotoDocument {
    pub source_url: PathBuf,
    original: RgbaImage,
    original_luminance: f64,
    pub layers: Vec<AdjustmentLayer>,
    history: Vec<Vec<AdjustmentLayer>>,
    pub is_modified: bool,
    pub saved_url: Option<PathBuf>,
    pub approved_web_editor_url: Option<String>,
}

impl PhotoDocument {
    pub fn open(source_url: &Path) -> Result<Self, UserIssue> {
        if std::fs::File::open(source_url).is_err() {
            return Err(UserIssue::new(format!(
                "Could not read image at {}.",
                file_name(source_url)
            )));
        }
        let original = Self::load(source_url)
            .filter(|i| i.width() > 0 && i.height() > 0)
            .ok_or_else(|| UserIssue::new("Select a valid image file."))?;
        Ok(Self {
            source_url: source_url.to_path_buf(),
            original_luminance: measure_luminance(&original).0,
            original,
            layers: vec![],
            history: vec![],
            is_modified: false,
            saved_url: None,
            approved_web_editor_url: None,
        })
    }

    /// PNG and JPEG directly; anything else ffmpeg understands becomes a PNG first.
    fn load(path: &Path) -> Option<RgbaImage> {
        if let Ok(image) = image::open(path) {
            return Some(image.to_rgba8());
        }
        let output = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args([
                "-frames:v",
                "1",
                "-pix_fmt",
                "rgba",
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "-",
            ])
            .output()
            .ok()?;
        image::load_from_memory_with_format(&output.stdout, ImageFormat::Png)
            .ok()
            .map(|i| i.to_rgba8())
    }

    pub fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn set_approved_web_editor(&mut self, url: &str) -> Result<(), UserIssue> {
        let host = url
            .get(..8)
            .filter(|scheme| scheme.eq_ignore_ascii_case("https://"))
            .and_then(|_| url[8..].split(['/', '?', '#']).next());
        if host.is_none_or(str::is_empty) {
            return Err(UserIssue::new(
                "Online editor must be an approved HTTPS URL.",
            ));
        }
        self.approved_web_editor_url = Some(url.to_string());
        Ok(())
    }

    pub fn add_layer(&mut self, layer: AdjustmentLayer) {
        self.history.push(self.layers.clone());
        self.layers.push(layer);
        self.is_modified = true;
    }

    pub fn set_layer_visibility(&mut self, name: &str, visible: bool) -> Result<(), UserIssue> {
        let needle = name.to_lowercase();
        let index = self
            .layers
            .iter()
            .position(|l| l.name.to_lowercase().contains(&needle))
            .ok_or_else(|| UserIssue::new(format!("No adjustment layer matching \"{name}\".")))?;
        self.history.push(self.layers.clone());
        self.layers[index].visible = visible;
        self.is_modified = true;
        Ok(())
    }

    pub fn refine_overexposure(&mut self) {
        self.history.push(self.layers.clone());
        self.layers.push(AdjustmentLayer::new(
            "Highlight Recovery",
            AdjustmentLayerKind::Curves(ToneCurve::REDUCE_OVEREXPOSURE),
        ));
        self.layers.push(AdjustmentLayer::new(
            "Exposure Trim",
            AdjustmentLayerKind::Exposure(-0.45),
        ));
        self.is_modified = true;
    }

    pub fn undo(&mut self) -> Result<(), UserIssue> {
        self.layers = self
            .history
            .pop()
            .ok_or_else(|| UserIssue::new("Nothing to undo in photo editor."))?;
        self.is_modified = true;
        Ok(())
    }

    /// Applies every visible layer to the untouched original, in linear light, and measures it.
    pub fn render(&self) -> (RgbaImage, PhotoInspection) {
        let to_linear: Vec<f64> = (0..256)
            .map(|v| {
                let c = f64::from(v) / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            })
            .collect();
        let to_byte = |linear: f64| {
            let c = linear.clamp(0.0, 1.0);
            let c = if c <= 0.0031308 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            (c.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        let active: Vec<&AdjustmentLayer> = self
            .layers
            .iter()
            .filter(|l| l.visible && l.opacity > 0.0)
            .collect();
        let mut output = self.original.clone();
        // Every pixel with the same color gets the same result, so each color is worked out once.
        let mut done: HashMap<[u8; 3], [u8; 3]> = HashMap::new();
        for pixel in output.pixels_mut() {
            let key = [pixel[0], pixel[1], pixel[2]];
            let result = *done.entry(key).or_insert_with(|| {
                let mut rgb = key.map(|c| to_linear[c as usize]);
                for layer in &active {
                    match layer.kind {
                        AdjustmentLayerKind::Curves(curve) => rgb = rgb.map(|c| curve.at(c)),
                        AdjustmentLayerKind::Exposure(ev) => {
                            let gain = 2f64.powf(ev * layer.opacity);
                            rgb = rgb.map(|c| c * gain);
                        }
                        AdjustmentLayerKind::Saturation(amount) => {
                            let gray = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
                            rgb = rgb.map(|c| gray + (c - gray) * amount);
                        }
                        AdjustmentLayerKind::Contrast(amount) => {
                            rgb = rgb.map(|c| (c - 0.5) * amount + 0.5);
                        }
                    }
                }
                rgb.map(to_byte)
            });
            pixel[0] = result[0];
            pixel[1] = result[1];
            pixel[2] = result[2];
        }
        let (mean, clipped) = measure_luminance(&output);
        let inspection = PhotoInspection {
            source_url: self.source_url.clone(),
            width: output.width(),
            height: output.height(),
            original_mean_luminance: self.original_luminance,
            edited_mean_luminance: mean,
            clipped_highlight_ratio: clipped,
            is_overexposed: clipped > 0.15 || mean > 0.85,
            visible_layer_count: self.layers.iter().filter(|l| l.visible).count(),
            total_layer_count: self.layers.len(),
            is_modified: self.is_modified,
            saved_url: self.saved_url.clone(),
        };
        (output, inspection)
    }

    pub fn save(&mut self, directory: &Path, name: Option<&str>) -> Result<PathBuf, UserIssue> {
        std::fs::create_dir_all(directory)
            .map_err(|_| UserIssue::new(format!("Could not create {}.", directory.display())))?;
        let png = png_bytes(&self.render().0, "Could not encode edited photo.")?;
        let stem = self
            .source_url
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let raw = name.map_or_else(|| format!("{stem} Edited"), str::to_string);
        let clean = sanitize_title(&raw);
        let url = directory.join(format!(
            "{}.png",
            if clean.is_empty() {
                "Edited Photo"
            } else {
                &clean
            }
        ));
        write_atomic(&url, &png)?;
        self.saved_url = Some(url.clone());
        self.is_modified = false;
        Ok(url)
    }

    pub fn reopen_and_verify(url: &Path) -> Result<PhotoInspection, UserIssue> {
        let inspection = Self::open(url)?.render().1;
        Ok(PhotoInspection {
            source_url: url.to_path_buf(),
            visible_layer_count: 0,
            total_layer_count: 0,
            is_modified: false,
            saved_url: Some(url.to_path_buf()),
            ..inspection
        })
    }
}

/// The mean brightness and the share of blown highlights, sampled on a grid of at most 128 by 128.
fn measure_luminance(image: &RgbaImage) -> (f64, f64) {
    let (width, height) = image.dimensions();
    let (w, h) = (width.min(128), height.min(128));
    let mut sum = 0.0;
    let mut clipped = 0;
    for y in 0..h {
        for x in 0..w {
            let sx =
                (((f64::from(x) + 0.5) * f64::from(width) / f64::from(w)) as u32).min(width - 1);
            let sy =
                (((f64::from(y) + 0.5) * f64::from(height) / f64::from(h)) as u32).min(height - 1);
            let p = image.get_pixel(sx, sy);
            let lum = 0.2126 * f64::from(p[0]) / 255.0
                + 0.7152 * f64::from(p[1]) / 255.0
                + 0.0722 * f64::from(p[2]) / 255.0;
            sum += lum;
            if lum >= 0.96 {
                clipped += 1;
            }
        }
    }
    let total = f64::from((w * h).max(1));
    (sum / total, f64::from(clipped) / total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_curves_pass_through_their_points() {
        for curve in [
            ToneCurve::NEUTRAL,
            ToneCurve::BRIGHTEN_UNDEREXPOSED,
            ToneCurve::REDUCE_OVEREXPOSURE,
        ] {
            for (i, y) in curve.0.iter().enumerate() {
                assert!((curve.at(i as f64 / 4.0) - y).abs() < 1e-9);
            }
        }
        assert!((ToneCurve::NEUTRAL.at(0.4) - 0.4).abs() < 1e-9);
    }
}
