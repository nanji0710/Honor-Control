//! Colour pipeline, colour-space gamut mapping and screen modes.
//!
//! Mirrors the original C# `PixelTransformation`, `ColorModeController`,
//! `ColorPipelineBackup`, `DisplayColorProfile` glue and `AmdAdlWhitePoint`.
//! The Intel 3D LUT is driven through the driver's own `ControlLib.dll`
//! (IGCL) and the AMD white point through `atiadlxx.dll`/`atiadlxy.dll`
//! (ADL); both libraries are loaded dynamically at runtime and never bundled.
//!
//! Pure math and policy are kept in plain functions with unit tests. The
//! reverse-engineered IGCL/ADL structures are confined to the private
//! platform modules below.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::display::{self, Matrix3};
use crate::eyecare::gains as eye_care_gains;

use honor_core::settings::EyeCareTemperature;
pub use honor_core::settings::{EyeCareColorMode, EyeCareColorSpace};

// ===========================================================================
// Public types
// ===========================================================================

/// Samples per channel of the IGCL 3D LUT.
pub const LUT_SAMPLES: usize = 17;
/// Number of doubles in a 17x17x17 RGB 3D LUT (R, G, B interleaved).
pub const LUT_VALUE_COUNT: usize = LUT_SAMPLES * LUT_SAMPLES * LUT_SAMPLES * 3;

/// Maximum difference accepted after readback of a written LUT.
pub const QUANTIZATION_TOLERANCE: f64 = 2.0 / 1024.0 + 0.00001;

/// One of the colour modes PC Manager offers, with the target primaries,
/// white point and gamma taken from its own `BasicDisplay.xml`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorSpaceMode {
    pub space: EyeCareColorSpace,
    pub icc: &'static str,
    pub red_x: f64,
    pub red_y: f64,
    pub green_x: f64,
    pub green_y: f64,
    pub blue_x: f64,
    pub blue_y: f64,
    pub white_x: f64,
    pub white_y: f64,
    pub gamma: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColorApplyOutcome {
    pub space: EyeCareColorSpace,
    pub screen_mode: EyeCareColorMode,
    pub max_error: f64,
    pub profile_associated: bool,
    pub restored_native: bool,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ColorError {
    #[error("the Intel pixel-transformation pipeline is unavailable")]
    Unavailable,
    #[error("the graphics driver rejected the colour table")]
    Rejected,
    #[error("the colour table readback did not match (max error {max_error:.6})")]
    ReadbackMismatch { max_error: f64 },
    #[error("the colour table has {actual} values, expected {expected}")]
    InvalidLutLength { expected: usize, actual: usize },
    #[error("the original display colour pipeline could not be restored")]
    RestoreFailed,
    #[error("the original display gamma could not be restored")]
    GammaRestoreFailed,
    #[error("the 1D LUT tone pipeline is unavailable on this graphics card")]
    OneDLutUnavailable,
    #[error("HDR or automatic colour management is active")]
    HdrActive,
    #[error("no display was found")]
    NoDisplay,
    #[error("the AMD ADL white point backend is unavailable")]
    AmdAdlUnavailable,
    #[error("the original display white point could not be restored")]
    AmdAdlRestoreFailed,
    #[error("the graphics driver rejected the tone adjustment")]
    ToneRejected,
    #[error("{0}")]
    Message(String),
}

// ===========================================================================
// Mode table and colour math
// ===========================================================================

const PANEL_GAMMA: f64 = 2.2;
const COMFORT_GAMMA: f64 = 2.02;
const COMFORT_GAINS: [f64; 3] = [1.0, 0.97990, 0.96993];

const COMFORT_MATRIX: [f64; 9] = [
    0.905512, 0.0857587, 0.00872926, //
    0.0255248, 0.965821, 0.0086543, //
    0.0254665, 0.0858695, 0.888664,
];

// EbookValue0006 / 0612 / 1218 / 1824, divided by 1000. The four
// matrices darken and desaturate progressively over the day.
const EBOOK_MATRICES: [[f64; 9]; 4] = [
    [
        0.270, 0.631, 0.099, 0.235, 0.562, 0.086, 0.194, 0.482, 0.071,
    ],
    [
        0.333, 0.333, 0.189, 0.333, 0.333, 0.183, 0.333, 0.333, 0.161,
    ],
    [
        0.333, 0.333, 0.130, 0.333, 0.333, 0.120, 0.333, 0.333, 0.100,
    ],
    [
        0.310, 0.531, 0.099, 0.285, 0.462, 0.086, 0.244, 0.382, 0.071,
    ],
];

pub const MODES: [ColorSpaceMode; 13] = [
    ColorSpaceMode {
        space: EyeCareColorSpace::Srgb,
        icc: "Internet_and_Web.icc",
        red_x: 0.640,
        red_y: 0.330,
        green_x: 0.300,
        green_y: 0.600,
        blue_x: 0.150,
        blue_y: 0.060,
        white_x: 0.3127,
        white_y: 0.3290,
        gamma: 2.2,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::P3,
        icc: "Photography.icc",
        red_x: 0.680,
        red_y: 0.320,
        green_x: 0.265,
        green_y: 0.690,
        blue_x: 0.150,
        blue_y: 0.060,
        white_x: 0.3127,
        white_y: 0.3290,
        gamma: 2.2,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::CinemaD65,
        icc: "Digital_Cinema_P3-D65.icc",
        red_x: 0.680,
        red_y: 0.320,
        green_x: 0.265,
        green_y: 0.690,
        blue_x: 0.150,
        blue_y: 0.060,
        white_x: 0.3127,
        white_y: 0.3290,
        gamma: 2.6,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::CinemaDci,
        icc: "Digital_Cinema_P3-DCI.icc",
        red_x: 0.680,
        red_y: 0.320,
        green_x: 0.265,
        green_y: 0.690,
        blue_x: 0.150,
        blue_y: 0.060,
        white_x: 0.3140,
        white_y: 0.3510,
        gamma: 2.6,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::GraphicDesign,
        icc: "Graphic_Design.icc",
        red_x: 0.680,
        red_y: 0.320,
        green_x: 0.265,
        green_y: 0.690,
        blue_x: 0.150,
        blue_y: 0.060,
        white_x: 0.3456,
        white_y: 0.3585,
        gamma: 2.2,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::Hdtv,
        icc: "HDTV.icc",
        red_x: 0.640,
        red_y: 0.330,
        green_x: 0.300,
        green_y: 0.600,
        blue_x: 0.150,
        blue_y: 0.060,
        white_x: 0.3127,
        white_y: 0.3290,
        gamma: 2.4,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::Sdtv,
        icc: "SDTV_NTSC_Video.icc",
        red_x: 0.630,
        red_y: 0.340,
        green_x: 0.310,
        green_y: 0.595,
        blue_x: 0.155,
        blue_y: 0.070,
        white_x: 0.3127,
        white_y: 0.3290,
        gamma: 2.2,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::Sdtv9300,
        icc: "SDTV_NTSC_Video(9300K).icc",
        red_x: 0.630,
        red_y: 0.340,
        green_x: 0.310,
        green_y: 0.595,
        blue_x: 0.155,
        blue_y: 0.070,
        white_x: 0.2831,
        white_y: 0.2971,
        gamma: 2.2,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::SdtvPal,
        icc: "SDTV_PAL_Video.icc",
        red_x: 0.640,
        red_y: 0.330,
        green_x: 0.290,
        green_y: 0.600,
        blue_x: 0.150,
        blue_y: 0.060,
        white_x: 0.3127,
        white_y: 0.3290,
        gamma: 2.2,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::PhotographyPrinting,
        icc: "Photography_and_Printing.icc",
        red_x: 0.640,
        red_y: 0.330,
        green_x: 0.210,
        green_y: 0.710,
        blue_x: 0.150,
        blue_y: 0.060,
        white_x: 0.3127,
        white_y: 0.3290,
        gamma: 2.2,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::GamePro,
        icc: "Game_Pro.icc",
        red_x: 0.680,
        red_y: 0.320,
        green_x: 0.265,
        green_y: 0.690,
        blue_x: 0.150,
        blue_y: 0.060,
        white_x: 0.3127,
        white_y: 0.3290,
        gamma: 1.8,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::MagicP3,
        icc: "MagicP3.icc",
        red_x: 0.6790,
        red_y: 0.3179,
        green_x: 0.2735,
        green_y: 0.6914,
        blue_x: 0.1492,
        blue_y: 0.0597,
        white_x: 0.3123,
        white_y: 0.3267,
        gamma: 2.2,
    },
    ColorSpaceMode {
        space: EyeCareColorSpace::MagicVivid,
        icc: "MagicVivid.icc",
        red_x: 0.6766,
        red_y: 0.3217,
        green_x: 0.2603,
        green_y: 0.7021,
        blue_x: 0.1417,
        blue_y: 0.0553,
        white_x: 0.3080,
        white_y: 0.3277,
        gamma: 2.2,
    },
];

/// Order used by the C# overview tile and `AvailableColorSpaces()`.
pub const ALL_COLOR_SPACES: [EyeCareColorSpace; 14] = [
    EyeCareColorSpace::Native,
    EyeCareColorSpace::Srgb,
    EyeCareColorSpace::P3,
    EyeCareColorSpace::CinemaD65,
    EyeCareColorSpace::CinemaDci,
    EyeCareColorSpace::Hdtv,
    EyeCareColorSpace::Sdtv,
    EyeCareColorSpace::Sdtv9300,
    EyeCareColorSpace::SdtvPal,
    EyeCareColorSpace::GraphicDesign,
    EyeCareColorSpace::PhotographyPrinting,
    EyeCareColorSpace::GamePro,
    EyeCareColorSpace::MagicP3,
    EyeCareColorSpace::MagicVivid,
];

pub fn color_space_modes() -> &'static [ColorSpaceMode] {
    &MODES
}

pub fn color_space_mode(space: EyeCareColorSpace) -> Option<&'static ColorSpaceMode> {
    MODES.iter().find(|mode| mode.space == space)
}

/// The index PC Manager uses for a mode: 0 for sRGB through 12 for Vivid.
pub fn mode_index(space: EyeCareColorSpace) -> i32 {
    space.raw() - 1
}

pub fn profile_name(space: EyeCareColorSpace) -> &'static str {
    if space == EyeCareColorSpace::Native {
        display::NATIVE_PROFILE
    } else {
        color_space_mode(space)
            .map(|mode| mode.icc)
            .unwrap_or(display::NATIVE_PROFILE)
    }
}

pub fn build_identity_lut() -> Vec<f64> {
    let stride = (LUT_SAMPLES - 1) as f64;
    let mut values = vec![0.0f64; LUT_VALUE_COUNT];
    let mut index = 0usize;
    while index < values.len() {
        let cube = index / 3;
        values[index] = (cube / (LUT_SAMPLES * LUT_SAMPLES)) as f64 / stride;
        values[index + 1] = ((cube / LUT_SAMPLES) % LUT_SAMPLES) as f64 / stride;
        values[index + 2] = (cube % LUT_SAMPLES) as f64 / stride;
        index += 3;
    }
    values
}

pub fn to_linear(value: f64) -> f64 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

pub fn to_encoded(value: f64) -> f64 {
    if value <= 0.0031308 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

fn adjust_encoded(encoded: f64, exponent: f64) -> f64 {
    if (exponent - 1.0).abs() < 1e-9 {
        encoded
    } else {
        encoded.powf(exponent)
    }
}

fn mat3_mul_vec(matrix: &Matrix3, vector: &[f64; 3]) -> [f64; 3] {
    let mut result = [0.0f64; 3];
    for (row, value) in result.iter_mut().enumerate() {
        *value =
            matrix[row][0] * vector[0] + matrix[row][1] * vector[1] + matrix[row][2] * vector[2];
    }
    result
}

/// RGB-to-XYZ matrix of a set of primaries, normalised to the given white.
pub fn primaries_to_xyz(
    red: (f64, f64),
    green: (f64, f64),
    blue: (f64, f64),
    white: (f64, f64),
) -> Option<Matrix3> {
    let (rx, ry) = red;
    let (gx, gy) = green;
    let (bx, by) = blue;
    let (wx, wy) = white;
    if ry == 0.0 || gy == 0.0 || by == 0.0 || wy == 0.0 {
        return None;
    }

    let matrix: Matrix3 = [
        [rx / ry, gx / gy, bx / by],
        [1.0, 1.0, 1.0],
        [
            (1.0 - rx - ry) / ry,
            (1.0 - gx - gy) / gy,
            (1.0 - bx - by) / by,
        ],
    ];
    let white_xyz = [wx / wy, 1.0, (1.0 - wx - wy) / wy];
    let inverse = display::invert_matrix3(&matrix)?;
    let scale = mat3_mul_vec(&inverse, &white_xyz);

    let mut result = matrix;
    for column in 0..3 {
        for row in 0..3 {
            result[row][column] *= scale[column];
        }
    }
    Some(result)
}

/// Panel^-1 x target: the panel values that make the screen reproduce the
/// target space. `None` for native or when the target/panel is missing.
pub fn analytic_mapping(space: EyeCareColorSpace, panel: &Matrix3) -> Option<(Matrix3, f64)> {
    if space == EyeCareColorSpace::Native {
        return None;
    }
    let target = color_space_mode(space)?;
    let target_primaries = primaries_to_xyz(
        (target.red_x, target.red_y),
        (target.green_x, target.green_y),
        (target.blue_x, target.blue_y),
        (target.white_x, target.white_y),
    )?;
    let panel_inverse = display::invert_matrix3(panel)?;
    Some((
        display::multiply_matrix3(&panel_inverse, &target_primaries),
        target.gamma,
    ))
}

pub fn apply_analytic_mapping(
    mapping: &Matrix3,
    red: f64,
    green: f64,
    blue: f64,
    gamma: f64,
) -> (f64, f64, f64) {
    let lr = to_linear(red);
    let lg = to_linear(green);
    let lb = to_linear(blue);
    let x = mapping[0][0] * lr + mapping[0][1] * lg + mapping[0][2] * lb;
    let y = mapping[1][0] * lr + mapping[1][1] * lg + mapping[1][2] * lb;
    let z = mapping[2][0] * lr + mapping[2][1] * lg + mapping[2][2] * lb;
    let exponent = gamma / PANEL_GAMMA;
    (
        adjust_encoded(to_encoded(x.clamp(0.0, 1.0)), exponent),
        adjust_encoded(to_encoded(y.clamp(0.0, 1.0)), exponent),
        adjust_encoded(to_encoded(z.clamp(0.0, 1.0)), exponent),
    )
}

/// Analytic fallback used only when the panel has no factory table.
pub fn build_analytic_lut_with_primaries(
    space: EyeCareColorSpace,
    panel: &Matrix3,
) -> Option<Vec<f64>> {
    let (mapping, gamma) = analytic_mapping(space, panel)?;
    let baseline = build_identity_lut();
    let mut values = vec![0.0f64; baseline.len()];
    let mut index = 0usize;
    while index + 2 < baseline.len() {
        let (r, g, b) = apply_analytic_mapping(
            &mapping,
            baseline[index],
            baseline[index + 1],
            baseline[index + 2],
            gamma,
        );
        values[index] = r;
        values[index + 1] = g;
        values[index + 2] = b;
        index += 3;
    }
    Some(values)
}

fn analytic_baseline(space: EyeCareColorSpace) -> Vec<f64> {
    match display::panel_primaries() {
        Some(panel) => {
            build_analytic_lut_with_primaries(space, &panel).unwrap_or_else(build_identity_lut)
        }
        None => build_identity_lut(),
    }
}

fn baseline_for(space: EyeCareColorSpace) -> Vec<f64> {
    if space == EyeCareColorSpace::Native {
        return build_identity_lut();
    }
    let index = mode_index(space);
    if index >= 0 {
        if let Some(factory) = display::factory_calibration_for_mode(index) {
            if factory.len() == LUT_VALUE_COUNT {
                return factory;
            }
        }
    }
    analytic_baseline(space)
}

pub fn ebook_matrix_for_hour(local_hour: i32) -> &'static [f64; 9] {
    let block = (local_hour.clamp(0, 23) / 6) as usize;
    &EBOOK_MATRICES[block.min(EBOOK_MATRICES.len() - 1)]
}

pub fn screen_mode_matrix(
    screen_mode: EyeCareColorMode,
    local_hour: i32,
) -> Option<&'static [f64; 9]> {
    match screen_mode {
        EyeCareColorMode::Ebook => Some(ebook_matrix_for_hour(local_hour)),
        EyeCareColorMode::Comfort => Some(&COMFORT_MATRIX),
        EyeCareColorMode::Off => None,
    }
}

/// Applies the cross-channel e-book/comfort matrix on top of a baseline LUT.
pub fn compose_screen_mode_lut(
    baseline: &[f64],
    screen_mode: EyeCareColorMode,
    local_hour: i32,
) -> Vec<f64> {
    let Some(matrix) = screen_mode_matrix(screen_mode, local_hour) else {
        return baseline.to_vec();
    };
    let mut values = vec![0.0f64; baseline.len()];
    for (chunk_index, chunk) in baseline.chunks_exact(3).enumerate() {
        let index = chunk_index * 3;
        let (r, g, b) = (chunk[0], chunk[1], chunk[2]);
        values[index] = (matrix[0] * r + matrix[1] * g + matrix[2] * b).clamp(0.0, 1.0);
        values[index + 1] = (matrix[3] * r + matrix[4] * g + matrix[5] * b).clamp(0.0, 1.0);
        values[index + 2] = (matrix[6] * r + matrix[7] * g + matrix[8] * b).clamp(0.0, 1.0);
    }
    values
}

/// Builds the full 3D LUT for a colour space and screen mode.
pub fn build_color_lut(
    space: EyeCareColorSpace,
    screen_mode: EyeCareColorMode,
    local_hour: i32,
) -> Vec<f64> {
    let baseline = baseline_for(space);
    compose_screen_mode_lut(&baseline, screen_mode, local_hour)
}

/// Evaluates the 1D LUT B curve combining eye comfort and comfort display.
pub fn evaluate_one_d_lut(
    x: f64,
    eye_care: bool,
    temperature: EyeCareTemperature,
    comfort: bool,
) -> (f64, f64, f64) {
    let base_level = if comfort {
        x.clamp(0.0, 1.0).powf(COMFORT_GAMMA / PANEL_GAMMA)
    } else {
        x
    };
    let (mut r, mut g, mut b) = (base_level, base_level, base_level);
    if comfort {
        r *= COMFORT_GAINS[0];
        g *= COMFORT_GAINS[1];
        b *= COMFORT_GAINS[2];
    }
    if eye_care {
        let (er, eg, eb) = eye_care_gains(temperature);
        r *= er;
        g *= eg;
        b *= eb;
    }
    (r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0))
}

// ===========================================================================
// Capability detection
// ===========================================================================

/// True when an Intel 3D-LUT block is present. False anywhere else.
pub fn is_color_pipeline_supported() -> bool {
    igcl::is_available()
}

/// True when the Intel 3-channel 1D-LUT block (1D LUT B) is present.
pub fn is_one_d_lut_supported() -> bool {
    igcl::is_one_d_lut_available()
}

/// Screen modes share the 3D LUT block with the colour spaces.
pub fn is_screen_mode_supported() -> bool {
    is_color_pipeline_supported()
}

/// Pure availability rule: native always works; another mode needs its own
/// factory table or the measured panel primaries from the OEM ICC profile.
pub fn mode_availability_rule(
    space: EyeCareColorSpace,
    has_factory_table: bool,
    has_panel_primaries: bool,
) -> bool {
    if space == EyeCareColorSpace::Native {
        return true;
    }
    let index = mode_index(space);
    (index >= 0 && has_factory_table) || (color_space_mode(space).is_some() && has_panel_primaries)
}

pub fn color_space_is_supported(space: EyeCareColorSpace) -> bool {
    if space == EyeCareColorSpace::Native {
        return true;
    }
    let index = mode_index(space);
    let has_factory = index >= 0 && display::factory_calibration_for_mode(index).is_some();
    let has_primaries = color_space_mode(space).is_some() && display::is_color_profile_available();
    has_factory || has_primaries
}

/// True when at least one mode besides native can change the picture.
pub fn is_color_space_available() -> bool {
    MODES
        .iter()
        .any(|mode| color_space_is_supported(mode.space))
}

pub fn available_color_spaces() -> Vec<EyeCareColorSpace> {
    available_color_spaces_with(
        |index| display::factory_calibration_for_mode(index).is_some(),
        display::is_color_profile_available(),
    )
}

fn available_color_spaces_with(
    factory_table_exists: impl Fn(i32) -> bool,
    has_panel_primaries: bool,
) -> Vec<EyeCareColorSpace> {
    ALL_COLOR_SPACES
        .iter()
        .copied()
        .filter(|space| {
            if *space == EyeCareColorSpace::Native {
                return true;
            }
            let index = mode_index(*space);
            (index >= 0 && factory_table_exists(index))
                || (color_space_mode(*space).is_some() && has_panel_primaries)
        })
        .collect()
}

// ===========================================================================
// Shared Windows helpers
// ===========================================================================

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn local_data_dir() -> PathBuf {
    if let Some(base) = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
        return PathBuf::from(base).join("HonorMagicBookHelper");
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()) {
        return PathBuf::from(profile)
            .join("AppData")
            .join("Local")
            .join("HonorMagicBookHelper");
    }
    std::env::temp_dir().join("HonorMagicBookHelper")
}

#[cfg(windows)]
fn system_directory() -> Option<PathBuf> {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut buffer = vec![0u16; 260];
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 {
        return None;
    }
    if length > buffer.len() {
        buffer.resize(length + 1, 0);
        let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
        if length == 0 || length > buffer.len() {
            return None;
        }
    }
    Some(PathBuf::from(crate::win::from_wide(&buffer)))
}

#[cfg(windows)]
unsafe fn resolve_export<T: Copy>(
    module: windows::Win32::Foundation::HMODULE,
    name: &str,
) -> Option<T> {
    use windows::Win32::System::LibraryLoader::GetProcAddress;
    use windows::core::PCSTR;

    let symbol = std::ffi::CString::new(name).ok()?;
    let procedure = unsafe { GetProcAddress(module, PCSTR(symbol.as_ptr().cast())) }?;
    Some(unsafe { std::mem::transmute_copy(&procedure) })
}

/// Local hour (0-23) used to pick the e-book matrix block.
pub fn local_hour() -> i32 {
    #[cfg(windows)]
    {
        unsafe { windows::Win32::System::SystemInformation::GetLocalTime().wHour as i32 }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

// ===========================================================================
// PixelTransformation outcome/readback types shared with the IGCL module
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PixelTransformationOutcome {
    Applied,
    Unavailable,
    Rejected,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PixelTransformationResult {
    pub(crate) outcome: PixelTransformationOutcome,
    pub(crate) error: f64,
}

impl PixelTransformationResult {
    pub(crate) fn applied(error: f64) -> Self {
        Self {
            outcome: PixelTransformationOutcome::Applied,
            error,
        }
    }

    pub(crate) fn unavailable() -> Self {
        Self {
            outcome: PixelTransformationOutcome::Unavailable,
            error: f64::NAN,
        }
    }

    pub(crate) fn rejected(error: f64) -> Self {
        Self {
            outcome: PixelTransformationOutcome::Rejected,
            error,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LutReadStatus {
    Default,
    Custom,
    Failed,
}

#[derive(Debug, Clone)]
pub(crate) struct LutReadResult {
    pub(crate) status: LutReadStatus,
    pub(crate) values: Option<Vec<f64>>,
}

fn failed_lut_read() -> LutReadResult {
    LutReadResult {
        status: LutReadStatus::Failed,
        values: None,
    }
}

// ===========================================================================
// Colour pipeline backup and profile association
// ===========================================================================

const PIPELINE_NATIVE_MARKER: u8 = 0;
const PIPELINE_CUSTOM_MARKER: u8 = 1;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PipelineBackupState {
    Native,
    Custom(Vec<f64>),
}

pub(crate) fn encode_pipeline_backup(state: &PipelineBackupState) -> Vec<u8> {
    match state {
        PipelineBackupState::Native => vec![PIPELINE_NATIVE_MARKER],
        PipelineBackupState::Custom(values) => {
            let mut bytes = Vec::with_capacity(1 + values.len() * 8);
            bytes.push(PIPELINE_CUSTOM_MARKER);
            for value in values {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes
        }
    }
}

pub(crate) fn decode_pipeline_backup(bytes: &[u8]) -> Option<PipelineBackupState> {
    if bytes.len() == 1 && bytes[0] == PIPELINE_NATIVE_MARKER {
        return Some(PipelineBackupState::Native);
    }
    if bytes.len() > 1 && bytes[0] == PIPELINE_CUSTOM_MARKER && (bytes.len() - 1) % 8 == 0 {
        let count = (bytes.len() - 1) / 8;
        let mut values = Vec::with_capacity(count);
        for index in 0..count {
            let start = 1 + index * 8;
            let mut chunk = [0u8; 8];
            chunk.copy_from_slice(&bytes[start..start + 8]);
            values.push(f64::from_le_bytes(chunk));
        }
        return Some(PipelineBackupState::Custom(values));
    }
    None
}

fn backup_gate() -> &'static Mutex<()> {
    static GATE: OnceLock<Mutex<()>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(()))
}

fn pipeline_backup_path() -> PathBuf {
    local_data_dir().join("pixel-transformation.bin")
}

fn one_d_lut_marker_path() -> PathBuf {
    local_data_dir().join("onedlut-active.flag")
}

fn profile_backup_path() -> PathBuf {
    local_data_dir().join("icc-profile.txt")
}

fn create_parent_directory(path: &Path) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
}

pub fn has_color_pipeline_backup() -> bool {
    pipeline_backup_path().exists()
}

fn capture_color_pipeline_backup() {
    let _guard = lock_unpoisoned(backup_gate());
    let path = pipeline_backup_path();
    if path.exists() {
        return;
    }
    let current = igcl::read();
    if current.status == LutReadStatus::Failed {
        return;
    }
    let state = if current.status == LutReadStatus::Custom {
        match current.values {
            Some(values) => PipelineBackupState::Custom(values),
            None => PipelineBackupState::Native,
        }
    } else {
        PipelineBackupState::Native
    };
    create_parent_directory(&path);
    let bytes = encode_pipeline_backup(&state);
    let _ = std::fs::write(&path, bytes);
}

/// Puts back what was captured and forgets it. Returns false if nothing was saved.
pub fn restore_color_pipeline_backup() -> bool {
    let _guard = lock_unpoisoned(backup_gate());
    let path = pipeline_backup_path();
    let Ok(bytes) = std::fs::read(&path) else {
        return false;
    };
    let Some(state) = decode_pipeline_backup(&bytes) else {
        return false;
    };
    let success = match state {
        PipelineBackupState::Native => igcl::restore_native(),
        PipelineBackupState::Custom(values) => {
            if values.len() == LUT_VALUE_COUNT {
                matches!(
                    igcl::apply(&values).outcome,
                    PixelTransformationOutcome::Applied
                )
            } else {
                false
            }
        }
    };
    if success {
        let _ = std::fs::remove_file(&path);
        true
    } else {
        false
    }
}

pub fn forget_color_pipeline_backup() {
    let _guard = lock_unpoisoned(backup_gate());
    let path = pipeline_backup_path();
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
}

pub fn has_one_d_lut_backup() -> bool {
    one_d_lut_marker_path().exists()
}

pub(crate) fn mark_one_d_lut_active() {
    let _guard = lock_unpoisoned(backup_gate());
    let path = one_d_lut_marker_path();
    if path.exists() {
        return;
    }
    create_parent_directory(&path);
    let _ = std::fs::write(&path, [1u8]);
}

pub(crate) fn clear_one_d_lut_active() {
    let _guard = lock_unpoisoned(backup_gate());
    let path = one_d_lut_marker_path();
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
}

pub(crate) fn capture_profile_backup(previous_profile: Option<&str>) {
    let _guard = lock_unpoisoned(backup_gate());
    let path = profile_backup_path();
    if path.exists() {
        return;
    }
    create_parent_directory(&path);
    let _ = std::fs::write(&path, previous_profile.unwrap_or(""));
}

pub(crate) fn read_profile_backup() -> Option<String> {
    let _guard = lock_unpoisoned(backup_gate());
    let path = profile_backup_path();
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn has_profile_backup() -> bool {
    profile_backup_path().exists()
}

pub(crate) fn forget_profile_backup() {
    let _guard = lock_unpoisoned(backup_gate());
    let path = profile_backup_path();
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
}

// ===========================================================================
// Public 3D LUT apply/restore
// ===========================================================================

struct PipelineRuntimeState {
    lut_active: bool,
    lut_space: EyeCareColorSpace,
    lut_mode: EyeCareColorMode,
    profile_captured: bool,
    previous_profile: Option<String>,
}

fn pipeline_state() -> &'static Mutex<PipelineRuntimeState> {
    static STATE: OnceLock<Mutex<PipelineRuntimeState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(PipelineRuntimeState {
            lut_active: false,
            lut_space: EyeCareColorSpace::Native,
            lut_mode: EyeCareColorMode::Off,
            profile_captured: false,
            previous_profile: None,
        })
    })
}

fn apply_profile_locked(state: &mut PipelineRuntimeState, space: EyeCareColorSpace) -> bool {
    let name = profile_name(space);
    if !display::is_profile_installed(name) {
        // The LUT changes the picture; the ICC profile only tells colour-managed
        // software what the screen is doing. Missing it downgrades, not fails.
        return false;
    }
    if !state.profile_captured {
        let previous = if has_profile_backup() {
            read_profile_backup()
        } else {
            display::get_associated_color_profile()
        };
        capture_profile_backup(previous.as_deref());
        state.previous_profile = previous;
        state.profile_captured = true;
    }
    display::try_associate_color_profile(name)
}

fn restore_profile_locked(state: &mut PipelineRuntimeState) -> bool {
    let previous = if state.profile_captured {
        state.previous_profile.clone()
    } else {
        if !has_profile_backup() {
            return true;
        }
        read_profile_backup()
    };
    if !state.profile_captured && !has_profile_backup() {
        return true;
    }
    if let Some(previous) = previous.as_deref().filter(|name| !name.is_empty()) {
        if !display::try_associate_color_profile(previous) {
            // Keep backup metadata until the association actually succeeds.
            return false;
        }
    }
    // An unassigned previous profile cannot be disassociated automatically;
    // the C# build only logs that and clears the backup marker as well.
    state.profile_captured = false;
    state.previous_profile = None;
    forget_profile_backup();
    true
}

fn error_from_result(result: PixelTransformationResult) -> ColorError {
    match result.outcome {
        PixelTransformationOutcome::Unavailable => ColorError::Unavailable,
        PixelTransformationOutcome::Rejected => {
            if result.error.is_finite() {
                ColorError::ReadbackMismatch {
                    max_error: result.error,
                }
            } else {
                ColorError::Rejected
            }
        }
        PixelTransformationOutcome::Applied => {
            ColorError::Message("unexpected outcome".to_string())
        }
    }
}

/// Applies a colour space plus screen mode through the Intel 3D LUT pipeline.
///
/// `Native` + `Off` restores the driver's own table instead of writing an
/// identity LUT, matching `EyeCareService.WantsLut`.
pub fn apply_color_pipeline(
    space: EyeCareColorSpace,
    screen_mode: EyeCareColorMode,
) -> Result<ColorApplyOutcome, ColorError> {
    if space == EyeCareColorSpace::Native && screen_mode == EyeCareColorMode::Off {
        restore_native_color_pipeline()?;
        return Ok(ColorApplyOutcome {
            space,
            screen_mode,
            max_error: 0.0,
            profile_associated: false,
            restored_native: true,
        });
    }

    let mut state = lock_unpoisoned(pipeline_state());
    let lut = build_color_lut(space, screen_mode, local_hour());
    if lut.len() != LUT_VALUE_COUNT {
        return Err(ColorError::InvalidLutLength {
            expected: LUT_VALUE_COUNT,
            actual: lut.len(),
        });
    }

    capture_color_pipeline_backup();
    let result = igcl::apply(&lut);
    if result.outcome != PixelTransformationOutcome::Applied {
        return Err(error_from_result(result));
    }

    state.lut_active = true;
    state.lut_space = space;
    state.lut_mode = screen_mode;
    let profile_associated = apply_profile_locked(&mut state, space);
    Ok(ColorApplyOutcome {
        space,
        screen_mode,
        max_error: result.error,
        profile_associated,
        restored_native: false,
    })
}

/// Restores the driver's native colour pipeline and the previous ICC profile.
pub fn restore_native_color_pipeline() -> Result<(), ColorError> {
    let mut state = lock_unpoisoned(pipeline_state());
    let has_backup = has_color_pipeline_backup();
    // Match C# SyncLutLocked: with no LUT active and no backup, restoring
    // native is a no-op (for example on a machine without the Intel block).
    if state.lut_active || has_backup {
        let restored = restore_color_pipeline_backup() || igcl::restore_native();
        if !restored {
            return Err(ColorError::RestoreFailed);
        }
    }
    restore_profile_locked(&mut state);
    state.lut_active = false;
    state.lut_space = EyeCareColorSpace::Native;
    state.lut_mode = EyeCareColorMode::Off;
    Ok(())
}

/// Convenience alias: screen modes are composed with the colour space in the
/// same 3D LUT, exactly as `ColorModeController.Build` does.
pub fn apply_screen_mode(
    space: EyeCareColorSpace,
    screen_mode: EyeCareColorMode,
) -> Result<ColorApplyOutcome, ColorError> {
    apply_color_pipeline(space, screen_mode)
}

// ===========================================================================
// Internal helpers for EyeCareToneController
// ===========================================================================

pub(crate) fn one_d_lut_available() -> bool {
    igcl::is_one_d_lut_available()
}

pub(crate) fn apply_one_d_lut_eye_care(
    eye_care: bool,
    temperature: EyeCareTemperature,
    comfort: bool,
) -> PixelTransformationResult {
    igcl::apply_one_d_lut(&|x| evaluate_one_d_lut(x, eye_care, temperature, comfort))
}

pub(crate) fn restore_one_d_lut_native_raw() -> bool {
    igcl::restore_one_d_lut_native()
}

/// Public form of `PixelTransformation.RestoreOneDLutNative`.
pub fn restore_one_d_lut_native() -> bool {
    igcl::restore_one_d_lut_native()
}

// ===========================================================================
// IGCL (Intel Graphics Control Library) driver access
// ===========================================================================

#[cfg(windows)]
mod igcl {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    use windows::core::PCWSTR;

    const BLOCK_SIZE: usize = 144;
    const READ_REQUEST_SIZE: usize = 272;
    const WRITE_REQUEST_SIZE: usize = 32;
    const ENCODER_PROPERTIES_SIZE: usize = 112;
    const ENCODER_OS_ID_OFFSET: usize = 8;
    const ENCODER_CONFIG_FLAGS_OFFSET: usize = 36;
    const ENCODER_FLAG_INTERNAL_DISPLAY: u32 = 0x0000_0001;
    const BLOCK_TYPE_ONE_D_LUT: i32 = 1;
    const BLOCK_TYPE_LUT: i32 = 2;
    const ONE_D_LUT_CONFIG_SIZE: i32 = 40;
    const ONE_D_LUT_CHANNELS_RGB: i32 = 3;
    const INVALID_DATA: u32 = 0x4800_000F;
    const FALSE_PROBE_COOLDOWN: Duration = Duration::from_millis(5_000);

    type CtlInitFn = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> u32;
    type CtlCloseFn = unsafe extern "C" fn(*mut c_void) -> u32;
    type EnumeratorFn = unsafe extern "C" fn(*mut c_void, *mut u32, *mut c_void) -> u32;
    type EncoderPropertiesFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
    type GetConfigFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
    type SetConfigFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;

    #[derive(Clone)]
    struct RawBuffer {
        words: Vec<u64>,
    }

    impl RawBuffer {
        fn zero(bytes: usize) -> Self {
            Self {
                words: vec![0u64; bytes.div_ceil(8)],
            }
        }

        fn as_mut_ptr(&mut self) -> *mut c_void {
            self.words.as_mut_ptr().cast()
        }

        fn write_i32(&mut self, offset: usize, value: i32) {
            let word = offset / 8;
            let shift = (offset % 8) * 8;
            let mask = 0xffff_ffffu64 << shift;
            self.words[word] = (self.words[word] & !mask) | ((value as u32 as u64) << shift);
        }

        fn read_i32(&self, offset: usize) -> i32 {
            let word = offset / 8;
            let shift = (offset % 8) * 8;
            let mask = 0xffff_ffffu64 << shift;
            ((self.words[word] & mask) >> shift) as u32 as i32
        }

        fn write_usize(&mut self, offset: usize, value: usize) {
            self.words[offset / 8] = value as u64;
        }

        fn read_f64_at_index(&self, index: usize) -> f64 {
            f64::from_bits(self.words[index])
        }
    }

    struct ProbeState {
        value: Option<bool>,
        last_false: Option<Instant>,
        generation: u64,
    }

    impl ProbeState {
        fn new() -> Self {
            Self {
                value: None,
                last_false: None,
                generation: 0,
            }
        }
    }

    struct ProbeGate {
        lut: ProbeState,
        one_d_lut: ProbeState,
    }

    fn probe_gate() -> &'static Mutex<ProbeGate> {
        static GATE: OnceLock<Mutex<ProbeGate>> = OnceLock::new();
        GATE.get_or_init(|| {
            Mutex::new(ProbeGate {
                lut: ProbeState::new(),
                one_d_lut: ProbeState::new(),
            })
        })
    }

    pub(super) fn is_available() -> bool {
        probe_cached(false)
    }

    pub(super) fn is_one_d_lut_available() -> bool {
        probe_cached(true)
    }

    fn probe_cached(one_d_lut: bool) -> bool {
        let gate = lock_unpoisoned(probe_gate());
        let state = if one_d_lut {
            &gate.one_d_lut
        } else {
            &gate.lut
        };
        if state.value == Some(true) {
            return true;
        }
        if state.value == Some(false)
            && state
                .last_false
                .map(|tick| tick.elapsed() < FALSE_PROBE_COOLDOWN)
                .unwrap_or(false)
        {
            return false;
        }
        let generation = state.generation;
        drop(gate);

        let block_type = if one_d_lut {
            BLOCK_TYPE_ONE_D_LUT
        } else {
            BLOCK_TYPE_LUT
        };
        let available = Session::open(block_type).is_some();

        let mut gate = lock_unpoisoned(probe_gate());
        let state = if one_d_lut {
            &mut gate.one_d_lut
        } else {
            &mut gate.lut
        };
        if available {
            state.value = Some(true);
            state.generation = state.generation.wrapping_add(1);
        } else if state.value != Some(true) && generation == state.generation {
            state.value = Some(false);
            state.last_false = Some(Instant::now());
        }
        available
    }

    struct IgclLibrary {
        module: HMODULE,
        init: CtlInitFn,
        close: CtlCloseFn,
        enumerate_devices: EnumeratorFn,
        enumerate_display_outputs: EnumeratorFn,
        get_encoder_properties: Option<EncoderPropertiesFn>,
        get_config: GetConfigFn,
        set_config: SetConfigFn,
    }

    impl Drop for IgclLibrary {
        fn drop(&mut self) {
            let _ = unsafe { FreeLibrary(self.module) };
        }
    }

    impl IgclLibrary {
        fn load() -> Option<Self> {
            let path = system_directory()?.join("ControlLib.dll");
            let path_text = path.to_string_lossy();
            let wide_path = crate::win::wide(&path_text);
            let module = unsafe { LoadLibraryW(PCWSTR(wide_path.as_ptr())) }.ok()?;

            macro_rules! required {
                ($name:literal, $ty:ty) => {
                    match unsafe { resolve_export::<$ty>(module, $name) } {
                        Some(function) => function,
                        None => {
                            let _ = unsafe { FreeLibrary(module) };
                            return None;
                        }
                    }
                };
            }

            let init = required!("ctlInit", CtlInitFn);
            let close = required!("ctlClose", CtlCloseFn);
            let enumerate_devices = required!("ctlEnumerateDevices", EnumeratorFn);
            let enumerate_display_outputs = required!("ctlEnumerateDisplayOutputs", EnumeratorFn);
            // Intel's IGCL export omits the second 't' in "Adapter" by specification.
            let get_encoder_properties = unsafe {
                resolve_export::<EncoderPropertiesFn>(
                    module,
                    "ctlGetAdaperDisplayEncoderProperties",
                )
            };
            let get_config = required!("ctlPixelTransformationGetConfig", GetConfigFn);
            let set_config = required!("ctlPixelTransformationSetConfig", SetConfigFn);

            Some(Self {
                module,
                init,
                close,
                enumerate_devices,
                enumerate_display_outputs,
                get_encoder_properties,
                get_config,
                set_config,
            })
        }

        fn enumerate(&self, handle: *mut c_void, call: EnumeratorFn) -> Vec<*mut c_void> {
            let mut count = 0u32;
            let status = unsafe { call(handle, &mut count, ptr::null_mut()) };
            if status != 0 || count == 0 || count > 64 {
                return Vec::new();
            }
            let mut buffer = vec![0usize; count as usize];
            let status = unsafe { call(handle, &mut count, buffer.as_mut_ptr().cast()) };
            if status != 0 {
                return Vec::new();
            }
            let length = (count as usize).min(buffer.len());
            buffer[..length]
                .iter()
                .map(|&pointer| pointer as *mut c_void)
                .collect()
        }

        fn enumerate_devices(&self, api: *mut c_void) -> Vec<*mut c_void> {
            self.enumerate(api, self.enumerate_devices)
        }

        fn enumerate_display_outputs(&self, device: *mut c_void) -> Vec<*mut c_void> {
            self.enumerate(device, self.enumerate_display_outputs)
        }

        fn try_read_encoder_properties(&self, display: *mut c_void) -> Option<(u32, u32)> {
            let function = self.get_encoder_properties?;
            let mut properties = RawBuffer::zero(ENCODER_PROPERTIES_SIZE);
            properties.write_i32(0, ENCODER_PROPERTIES_SIZE as i32);
            let status = unsafe { function(display, properties.as_mut_ptr()) };
            if status != 0 {
                return None;
            }
            Some((
                properties.read_i32(ENCODER_OS_ID_OFFSET) as u32,
                properties.read_i32(ENCODER_CONFIG_FLAGS_OFFSET) as u32,
            ))
        }

        fn find_block(&self, display: *mut c_void, block_type: i32) -> Option<(RawBuffer, i32)> {
            let mut request = RawBuffer::zero(READ_REQUEST_SIZE);
            request.write_i32(0, READ_REQUEST_SIZE as i32);
            let status = unsafe { (self.get_config)(display, request.as_mut_ptr()) };
            if status != 0 {
                return None;
            }
            let count = request.read_i32(256);
            if count <= 0 || count > 64 {
                return None;
            }
            let count = count as usize;

            let mut blocks = RawBuffer::zero(count * BLOCK_SIZE);
            for index in 0..count {
                blocks.write_i32(index * BLOCK_SIZE, BLOCK_SIZE as i32);
            }
            request.write_usize(264, blocks.as_mut_ptr() as usize);
            let status = unsafe { (self.get_config)(display, request.as_mut_ptr()) };
            if status != 0 {
                return None;
            }

            for index in 0..count {
                let offset = index * BLOCK_SIZE;
                if blocks.read_i32(offset + 12) != block_type {
                    continue;
                }
                let mut one_d_lut_samples = 0i32;
                if block_type == BLOCK_TYPE_LUT {
                    // Do not write a mismatched table if the driver reports a
                    // non-zero sample count different from our 17-point table.
                    let reported_samples = blocks.read_i32(offset + 24);
                    if reported_samples > 0 && reported_samples != LUT_SAMPLES as i32 {
                        continue;
                    }
                } else if block_type == BLOCK_TYPE_ONE_D_LUT {
                    // Intel exposes a 1-channel degamma block (1D LUT A) and a
                    // 3-channel RGB block (1D LUT B); eye comfort needs RGB.
                    let samples = blocks.read_i32(offset + 28);
                    let channels = blocks.read_i32(offset + 32);
                    if channels != ONE_D_LUT_CHANNELS_RGB || !(2..=65536).contains(&samples) {
                        continue;
                    }
                    one_d_lut_samples = samples;
                }

                let word_offset = offset / 8;
                let mut block = RawBuffer::zero(BLOCK_SIZE);
                block
                    .words
                    .copy_from_slice(&blocks.words[word_offset..word_offset + BLOCK_SIZE / 8]);
                return Some((block, one_d_lut_samples));
            }
            None
        }
    }

    struct Session {
        library: IgclLibrary,
        api: *mut c_void,
        display: *mut c_void,
        block: RawBuffer,
        one_d_lut_samples: i32,
    }

    impl Drop for Session {
        fn drop(&mut self) {
            if !self.api.is_null() {
                let _ = unsafe { (self.library.close)(self.api) };
                self.api = ptr::null_mut();
            }
        }
    }

    impl Session {
        fn open(block_type: i32) -> Option<Self> {
            let library = IgclLibrary::load()?;
            let mut init_args = RawBuffer::zero(36);
            init_args.write_i32(0, 36);
            init_args.write_i32(8, 0x0001_0000);
            let mut api: *mut c_void = ptr::null_mut();
            let status = unsafe { (library.init)(init_args.as_mut_ptr(), &mut api) };
            if status != 0 || api.is_null() {
                return None;
            }

            let mut session = Session {
                library,
                api,
                display: ptr::null_mut(),
                block: RawBuffer::zero(BLOCK_SIZE),
                one_d_lut_samples: 0,
            };
            let internal_target_id = display::find_internal_path().map(|path| path.target_id);
            let mut encoder_query_supported = false;
            let mut fallback: Option<(*mut c_void, RawBuffer, i32)> = None;
            let mut chosen: Option<(*mut c_void, RawBuffer, i32)> = None;

            'devices: for device in session.library.enumerate_devices(api) {
                for display_output in session.library.enumerate_display_outputs(device) {
                    let queried = if let Some((os_id, encoder_flags)) =
                        session.library.try_read_encoder_properties(display_output)
                    {
                        encoder_query_supported = true;
                        let is_internal = (encoder_flags & ENCODER_FLAG_INTERNAL_DISPLAY) != 0
                            || internal_target_id
                                .map(|target| target == os_id)
                                .unwrap_or(false);
                        if !is_internal {
                            continue;
                        }
                        true
                    } else {
                        false
                    };

                    let Some((block, samples)) =
                        session.library.find_block(display_output, block_type)
                    else {
                        continue;
                    };

                    if queried {
                        chosen = Some((display_output, block, samples));
                        break 'devices;
                    }
                    if fallback.is_none() {
                        fallback = Some((display_output, block, samples));
                    }
                }
            }

            let selected = if encoder_query_supported {
                chosen
            } else {
                chosen.or(fallback)
            };
            let (display_output, block, samples) = selected?;
            session.display = display_output;
            session.block = block;
            session.one_d_lut_samples = samples;
            Some(session)
        }

        fn prepare_block(&mut self, data: *mut c_void) {
            self.block.write_i32(0, BLOCK_SIZE as i32);
            self.block.write_i32(16, 24);
            self.block.write_i32(24, LUT_SAMPLES as i32);
            self.block.write_usize(32, data as usize);
        }

        fn prepare_one_d_lut_block(&mut self, data: *mut c_void) {
            self.block.write_i32(0, BLOCK_SIZE as i32);
            self.block.write_i32(16, ONE_D_LUT_CONFIG_SIZE);
            self.block.write_i32(24, 0);
            self.block.write_i32(28, self.one_d_lut_samples);
            self.block.write_i32(32, ONE_D_LUT_CHANNELS_RGB);
            self.block.write_usize(40, data as usize);
            self.block.write_usize(48, 0);
        }

        fn read(&mut self) -> LutReadResult {
            let mut data = RawBuffer::zero(LUT_VALUE_COUNT * 8);
            let mut request = RawBuffer::zero(READ_REQUEST_SIZE);
            request.write_i32(0, READ_REQUEST_SIZE as i32);
            request.write_i32(8, 1);
            request.write_i32(256, 1);
            request.write_usize(264, self.block.as_mut_ptr() as usize);
            self.prepare_block(data.as_mut_ptr());
            let result = unsafe { (self.library.get_config)(self.display, request.as_mut_ptr()) };
            self.block.write_usize(32, 0);
            if result == INVALID_DATA {
                return LutReadResult {
                    status: LutReadStatus::Default,
                    values: None,
                };
            }
            if result != 0 {
                return failed_lut_read();
            }
            let mut values = Vec::with_capacity(LUT_VALUE_COUNT);
            for index in 0..LUT_VALUE_COUNT {
                values.push(data.read_f64_at_index(index));
            }
            LutReadResult {
                status: LutReadStatus::Custom,
                values: Some(values),
            }
        }

        fn write(&mut self, values: &[f64]) -> bool {
            if values.len() != LUT_VALUE_COUNT {
                return false;
            }
            let mut data = RawBuffer::zero(values.len() * 8);
            for (index, value) in values.iter().enumerate() {
                data.words[index] = value.to_bits();
            }
            self.prepare_block(data.as_mut_ptr());
            let mut request = RawBuffer::zero(WRITE_REQUEST_SIZE);
            request.write_i32(0, WRITE_REQUEST_SIZE as i32);
            request.write_i32(8, 2);
            request.write_i32(16, 1);
            request.write_usize(24, self.block.as_mut_ptr() as usize);
            let status = unsafe { (self.library.set_config)(self.display, request.as_mut_ptr()) };
            self.block.write_usize(32, 0);
            status == 0
        }

        fn restore_native(&mut self, verify_default: bool) -> bool {
            let mut request = RawBuffer::zero(WRITE_REQUEST_SIZE);
            request.write_i32(0, WRITE_REQUEST_SIZE as i32);
            request.write_i32(8, 1);
            request.write_i32(16, 1);
            request.write_usize(24, self.block.as_mut_ptr() as usize);
            let status = unsafe { (self.library.set_config)(self.display, request.as_mut_ptr()) };
            if status != 0 {
                return false;
            }
            if !verify_default || self.one_d_lut_samples > 0 {
                return true;
            }
            self.read().status == LutReadStatus::Default
        }

        fn read_one_d_lut(&mut self) -> Option<Vec<f64>> {
            if self.one_d_lut_samples < 2 {
                return None;
            }
            let count = self.one_d_lut_samples as usize * 3;
            let mut data = RawBuffer::zero(count * 8);
            let mut request = RawBuffer::zero(READ_REQUEST_SIZE);
            request.write_i32(0, READ_REQUEST_SIZE as i32);
            request.write_i32(8, 1);
            request.write_i32(256, 1);
            request.write_usize(264, self.block.as_mut_ptr() as usize);
            self.prepare_one_d_lut_block(data.as_mut_ptr());
            let status = unsafe { (self.library.get_config)(self.display, request.as_mut_ptr()) };
            self.block.write_usize(40, 0);
            self.block.write_usize(48, 0);
            if status != 0 {
                return None;
            }
            let mut values = Vec::with_capacity(count);
            for index in 0..count {
                values.push(data.read_f64_at_index(index));
            }
            Some(values)
        }

        fn write_one_d_lut(&mut self, values: &[f64]) -> bool {
            if self.one_d_lut_samples < 2 || values.len() != self.one_d_lut_samples as usize * 3 {
                return false;
            }
            let mut data = RawBuffer::zero(values.len() * 8);
            for (index, value) in values.iter().enumerate() {
                data.words[index] = value.to_bits();
            }
            self.prepare_one_d_lut_block(data.as_mut_ptr());
            let mut request = RawBuffer::zero(WRITE_REQUEST_SIZE);
            request.write_i32(0, WRITE_REQUEST_SIZE as i32);
            request.write_i32(8, 2);
            request.write_i32(16, 1);
            request.write_usize(24, self.block.as_mut_ptr() as usize);
            let status = unsafe { (self.library.set_config)(self.display, request.as_mut_ptr()) };
            self.block.write_usize(40, 0);
            self.block.write_usize(48, 0);
            status == 0
        }
    }

    pub(super) fn read() -> LutReadResult {
        match Session::open(BLOCK_TYPE_LUT) {
            Some(mut session) => session.read(),
            None => failed_lut_read(),
        }
    }

    pub(super) fn restore_native() -> bool {
        match Session::open(BLOCK_TYPE_LUT) {
            Some(mut session) => session.restore_native(true),
            None => false,
        }
    }

    pub(super) fn restore_one_d_lut_native() -> bool {
        match Session::open(BLOCK_TYPE_ONE_D_LUT) {
            Some(mut session) => session.restore_native(true),
            None => false,
        }
    }

    pub(super) fn apply(lut: &[f64]) -> PixelTransformationResult {
        if lut.len() != LUT_VALUE_COUNT {
            return PixelTransformationResult::rejected(f64::NAN);
        }
        let Some(mut session) = Session::open(BLOCK_TYPE_LUT) else {
            return PixelTransformationResult::unavailable();
        };
        if !session.write(lut) {
            return PixelTransformationResult::rejected(f64::NAN);
        }
        let readback = session.read();
        if readback.status != LutReadStatus::Custom || readback.values.is_none() {
            // Roll back accepted writes whose readback failed so the panel is
            // not left tinted.
            let _ = session.restore_native(false);
            return PixelTransformationResult::rejected(f64::NAN);
        }
        let values = readback.values.unwrap_or_default();
        let mut error = 0.0f64;
        for (expected, actual) in lut.iter().zip(values.iter()) {
            error = error.max((actual - expected).abs());
        }
        if error <= QUANTIZATION_TOLERANCE {
            PixelTransformationResult::applied(error)
        } else {
            let _ = session.restore_native(false);
            PixelTransformationResult::rejected(error)
        }
    }

    pub(super) fn apply_one_d_lut(
        evaluate: &dyn Fn(f64) -> (f64, f64, f64),
    ) -> PixelTransformationResult {
        let Some(mut session) = Session::open(BLOCK_TYPE_ONE_D_LUT) else {
            return PixelTransformationResult::unavailable();
        };
        let samples = session.one_d_lut_samples;
        if samples < 2 {
            return PixelTransformationResult::unavailable();
        }
        let samples = samples as usize;
        let mut lut = vec![0.0f64; samples * 3];
        let denominator = samples as f64 - 1.0;
        for index in 0..samples {
            let (r, g, b) = evaluate(index as f64 / denominator);
            lut[index] = r.clamp(0.0, 1.0);
            lut[samples + index] = g.clamp(0.0, 1.0);
            lut[samples * 2 + index] = b.clamp(0.0, 1.0);
        }
        if !session.write_one_d_lut(&lut) {
            return PixelTransformationResult::rejected(f64::NAN);
        }
        let Some(readback) = session.read_one_d_lut() else {
            let _ = session.restore_native(false);
            return PixelTransformationResult::rejected(f64::NAN);
        };
        if readback.len() != lut.len() {
            let _ = session.restore_native(false);
            return PixelTransformationResult::rejected(f64::NAN);
        }
        let mut error = 0.0f64;
        for (expected, actual) in lut.iter().zip(readback.iter()) {
            error = error.max((actual - expected).abs());
        }
        if error <= QUANTIZATION_TOLERANCE {
            PixelTransformationResult::applied(error)
        } else {
            let _ = session.restore_native(false);
            PixelTransformationResult::rejected(error)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn raw_buffer_reads_and_writes_unaligned_i32() {
            let mut buffer = RawBuffer::zero(32);
            buffer.write_i32(0, 36);
            buffer.write_i32(8, 0x0001_0000);
            buffer.write_i32(12, -7);
            buffer.write_i32(28, 0x1234_5678);
            assert_eq!(buffer.read_i32(0), 36);
            assert_eq!(buffer.read_i32(8), 0x0001_0000);
            assert_eq!(buffer.read_i32(12), -7);
            assert_eq!(buffer.read_i32(28), 0x1234_5678);
            buffer.write_usize(16, 0x1122_3344_5566_7788);
            assert_eq!(buffer.words[2], 0x1122_3344_5566_7788);
        }
    }
}

#[cfg(not(windows))]
mod igcl {
    use super::*;

    pub(super) fn is_available() -> bool {
        false
    }

    pub(super) fn is_one_d_lut_available() -> bool {
        false
    }

    pub(super) fn read() -> LutReadResult {
        failed_lut_read()
    }

    pub(super) fn restore_native() -> bool {
        false
    }

    pub(super) fn restore_one_d_lut_native() -> bool {
        false
    }

    pub(super) fn apply(_lut: &[f64]) -> PixelTransformationResult {
        PixelTransformationResult::unavailable()
    }

    pub(super) fn apply_one_d_lut(
        _evaluate: &dyn Fn(f64) -> (f64, f64, f64),
    ) -> PixelTransformationResult {
        PixelTransformationResult::unavailable()
    }
}

// ===========================================================================
// AMD ADL white point (atiadlxx.dll / atiadlxy.dll)
// ===========================================================================

mod adl {
    use super::*;
    use std::collections::{BTreeMap, HashSet};

    const ADL_OK: i32 = 0;
    const ADAPTER_INFO_SIZE: usize = 0x624;
    const ADAPTER_INDEX_OFFSET: usize = 0x04;
    const ADAPTER_NAME_OFFSET: usize = 0x118;
    const ADAPTER_PNP_STRING_OFFSET: usize = 0x520;
    const DISPLAY_INFO_SIZE: usize = 0x228;
    const DISPLAY_LOGICAL_INDEX_OFFSET: usize = 0x00;
    const DISPLAY_LOGICAL_ADAPTER_INDEX_OFFSET: usize = 0x08;
    const DISPLAY_INFO_VALUE_OFFSET: usize = 0x224;
    const DISPLAY_NAME_OFFSET: usize = 0x14;
    const DISPLAY_MANUFACTURER_OFFSET: usize = 0x114;
    const DISPLAY_CONNECTOR_OFFSET: usize = 0x21C;
    const FIXED_STRING_LENGTH: usize = 256;
    const DISPLAY_INFO_MAPPED_FLAG: i32 = 0x02;
    const GAMUT_REF_DESTINATION: i32 = 0;
    const GAMUT_REF_SOURCE: i32 = 1;
    const GAMUT_SPACE_CUSTOM_BIT: i32 = 0x08;
    const WHITE_POINT_CUSTOM_BIT: i32 = 0x10;
    const GAMUT_FEATURE_WHITE_POINT: i32 = 1;
    const GAMUT_SPACE_CUSTOM: i32 = 8;
    const WHITE_POINT_READBACK_TOLERANCE: i32 = 2;
    const TRANSIENT_PROBE_RETRY_MS: u64 = 30_000;
    const SAVED_GAMUT_LENGTH: usize = 44;
    const MAX_BACKUP_ENTRIES: usize = 16;
    const MAX_IDENTITY_BYTES: usize = 512;
    const BACKUP_MAGIC: &[u8; 8] = b"ADLWP001";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum AmdAdlOutcome {
        Applied,
        Unavailable,
        NoDisplay,
        HdrActive,
        Failed,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct AmdAdlResult {
        pub outcome: AmdAdlOutcome,
        pub displays: i32,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum OpenFailure {
        LibraryAbsent,
        ExportsMissing,
        InitializationFailed,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ProbeStatus {
        Available,
        NoCapableDisplay,
        PermanentUnavailable,
        TransientFailure,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    #[repr(C)]
    struct AdlGamutInfo {
        supported_gamut_space: i32,
        supported_white_point: i32,
    }

    /// 44 bytes (0x2C): matches AMD ADL SDK `ADLGamutData`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    #[repr(C)]
    struct AdlGamutData {
        feature: i32,
        predefined_gamut: i32,
        predefined_white_point: i32,
        white_point_x: i32,
        white_point_y: i32,
        red_x: i32,
        red_y: i32,
        green_x: i32,
        green_y: i32,
        blue_x: i32,
        blue_y: i32,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct SavedDisplay {
        adapter_index: i32,
        display_index: i32,
        identity: String,
        original: AdlGamutData,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct DisplayRef {
        adapter_index: i32,
        display_index: i32,
        identity: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct EnumeratedDisplay {
        adapter_index: i32,
        display_index: i32,
        identity: String,
        capable: bool,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum BackupMatchKind {
        Matched,
        Stale,
        Unknown,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct BackupMatch {
        saved: SavedDisplay,
        current: DisplayRef,
        kind: BackupMatchKind,
    }

    #[derive(Debug, Default)]
    struct Enumeration {
        displays: Vec<EnumeratedDisplay>,
        capable_displays: Vec<EnumeratedDisplay>,
        mapped_count: i32,
        complete: bool,
        capability_known: bool,
        detail: String,
    }

    impl Enumeration {
        fn new() -> Self {
            Self {
                capability_known: true,
                ..Self::default()
            }
        }
    }

    #[derive(Debug, Default)]
    struct CapsAccumulator {
        first_observed: Option<String>,
        first_capable: Option<String>,
    }

    impl CapsAccumulator {
        fn record(&mut self, caps: AdlGamutInfo) {
            let text = format!(
                "space=0x{:X}, wp=0x{:X}",
                caps.supported_gamut_space, caps.supported_white_point
            );
            if self.first_observed.is_none() {
                self.first_observed = Some(text.clone());
            }
            if self.first_capable.is_none()
                && supports_custom_white_point(
                    caps.supported_gamut_space,
                    caps.supported_white_point,
                )
            {
                self.first_capable = Some(text);
            }
        }

        fn summary(&self) -> Option<&str> {
            self.first_capable
                .as_deref()
                .or(self.first_observed.as_deref())
        }
    }

    /// Converts RGB gains into CIE 1931 white-point chromaticity scaled by
    /// 10,000, using the D65 weights from `BasicDisplayAdapter.dll`.
    fn compute_white_point_10000(red: f64, green: f64, blue: f64) -> (i32, i32) {
        let x = red * 0.95047;
        let y = green;
        let z = blue * 1.08883;
        let sum = x + y + z;
        if !sum.is_finite() || sum <= 0.0 {
            return (3127, 3290);
        }
        ((x / sum * 10000.0) as i32, (y / sum * 10000.0) as i32)
    }

    fn supports_custom_white_point(supported_gamut_space: i32, supported_white_point: i32) -> bool {
        (supported_gamut_space & GAMUT_SPACE_CUSTOM_BIT) != 0
            && (supported_white_point & WHITE_POINT_CUSTOM_BIT) != 0
    }

    fn build_white_point_gamut_data(white_point_x: i32, white_point_y: i32) -> AdlGamutData {
        AdlGamutData {
            feature: GAMUT_FEATURE_WHITE_POINT,
            predefined_gamut: GAMUT_SPACE_CUSTOM,
            predefined_white_point: 0,
            white_point_x,
            white_point_y,
            ..AdlGamutData::default()
        }
    }

    fn matches_white_point(expected: &AdlGamutData, actual: &AdlGamutData, tolerance: i32) -> bool {
        actual.feature == expected.feature
            && actual.predefined_gamut == expected.predefined_gamut
            && (i64::from(actual.white_point_x) - i64::from(expected.white_point_x)).abs()
                <= i64::from(tolerance)
            && (i64::from(actual.white_point_y) - i64::from(expected.white_point_y)).abs()
                <= i64::from(tolerance)
    }

    fn is_permanent_open_failure(failure: OpenFailure) -> bool {
        matches!(
            failure,
            OpenFailure::LibraryAbsent | OpenFailure::ExportsMissing
        )
    }

    fn read_fixed_ansi_string(buffer: &[u8], offset: usize, length: usize) -> String {
        if length == 0 || offset >= buffer.len() {
            return String::new();
        }
        let end = buffer.len().min(offset.saturating_add(length));
        let mut slice = &buffer[offset..end];
        if let Some(terminator) = slice.iter().position(|&value| value == 0) {
            slice = &slice[..terminator];
        }
        slice
            .iter()
            .filter(|&&value| (0x20..=0x7E).contains(&value))
            .map(|&value| value as char)
            .collect::<String>()
            .trim()
            .to_string()
    }

    fn build_display_identity(
        adapter_key: &str,
        display_name: &str,
        manufacturer: &str,
        connector: i32,
    ) -> String {
        let name = display_name.trim();
        let maker = manufacturer.trim();
        if name.is_empty() && maker.is_empty() {
            return String::new();
        }
        format!("{}|{}|{}|c{}", adapter_key.trim(), name, maker, connector)
    }

    fn identity_compatible(saved_identity: &str, current_identity: &str) -> bool {
        saved_identity.is_empty()
            || current_identity.is_empty()
            || saved_identity == current_identity
    }

    fn match_backup_displays(
        saved: &[SavedDisplay],
        current: &[DisplayRef],
        enumeration_complete: bool,
    ) -> Vec<BackupMatch> {
        let mut matches: Vec<Option<BackupMatch>> = (0..saved.len()).map(|_| None).collect();
        let mut used = vec![false; current.len()];
        let mut resolved = vec![false; saved.len()];

        // Same indices are the strongest hint when identity is missing or unchanged.
        for s in 0..saved.len() {
            let entry = &saved[s];
            for c in 0..current.len() {
                if used[c]
                    || current[c].adapter_index != entry.adapter_index
                    || current[c].display_index != entry.display_index
                {
                    continue;
                }
                if !identity_compatible(&entry.identity, &current[c].identity) {
                    continue;
                }
                matches[s] = Some(BackupMatch {
                    saved: entry.clone(),
                    current: current[c].clone(),
                    kind: BackupMatchKind::Matched,
                });
                used[c] = true;
                resolved[s] = true;
                break;
            }
        }

        // Displays can be renumbered across reboot or topology changes; match by identity.
        for s in 0..saved.len() {
            if resolved[s] {
                continue;
            }
            let entry = &saved[s];
            if entry.identity.is_empty() {
                continue;
            }
            for c in 0..current.len() {
                if used[c]
                    || current[c].identity.is_empty()
                    || entry.identity != current[c].identity
                {
                    continue;
                }
                matches[s] = Some(BackupMatch {
                    saved: entry.clone(),
                    current: current[c].clone(),
                    kind: BackupMatchKind::Matched,
                });
                used[c] = true;
                resolved[s] = true;
                break;
            }
        }

        let identities_reliable =
            !current.is_empty() && current.iter().all(|display| !display.identity.is_empty());
        for s in 0..saved.len() {
            if resolved[s] {
                continue;
            }
            let entry = &saved[s];
            // Missing saved identities are only pruned when every current display
            // identity is reliable; otherwise the panel may have reappeared
            // without a readable name.
            let stale = enumeration_complete && !current.is_empty() && identities_reliable;
            matches[s] = Some(BackupMatch {
                saved: entry.clone(),
                current: DisplayRef {
                    adapter_index: 0,
                    display_index: 0,
                    identity: String::new(),
                },
                kind: if stale {
                    BackupMatchKind::Stale
                } else {
                    BackupMatchKind::Unknown
                },
            });
        }

        matches.into_iter().map(|entry| entry.unwrap()).collect()
    }

    fn read_i32_le(bytes: &[u8], offset: usize) -> i32 {
        let mut chunk = [0u8; 4];
        chunk.copy_from_slice(&bytes[offset..offset + 4]);
        i32::from_le_bytes(chunk)
    }

    fn write_gamut(destination: &mut [u8], data: &AdlGamutData) {
        let values = [
            data.feature,
            data.predefined_gamut,
            data.predefined_white_point,
            data.white_point_x,
            data.white_point_y,
            data.red_x,
            data.red_y,
            data.green_x,
            data.green_y,
            data.blue_x,
            data.blue_y,
        ];
        for (index, value) in values.iter().enumerate() {
            let start = index * 4;
            destination[start..start + 4].copy_from_slice(&value.to_le_bytes());
        }
    }

    fn read_gamut(source: &[u8]) -> AdlGamutData {
        AdlGamutData {
            feature: read_i32_le(source, 0),
            predefined_gamut: read_i32_le(source, 4),
            predefined_white_point: read_i32_le(source, 8),
            white_point_x: read_i32_le(source, 12),
            white_point_y: read_i32_le(source, 16),
            red_x: read_i32_le(source, 20),
            red_y: read_i32_le(source, 24),
            green_x: read_i32_le(source, 28),
            green_y: read_i32_le(source, 32),
            blue_x: read_i32_le(source, 36),
            blue_y: read_i32_le(source, 40),
        }
    }

    fn serialize_backup(entries: &[SavedDisplay]) -> Result<Vec<u8>, String> {
        if entries.len() > MAX_BACKUP_ENTRIES {
            return Err(format!(
                "too many AMD ADL white-point backup entries ({})",
                entries.len()
            ));
        }
        let mut encoded_identities = Vec::with_capacity(entries.len());
        let mut size = BACKUP_MAGIC.len() + 4;
        for entry in entries {
            let identity_bytes = entry.identity.as_bytes();
            if identity_bytes.len() > MAX_IDENTITY_BYTES {
                return Err("AMD ADL display identity is too long".to_string());
            }
            size += 12 + identity_bytes.len() + SAVED_GAMUT_LENGTH;
            encoded_identities.push(identity_bytes);
        }

        let mut buffer = vec![0u8; size];
        buffer[..BACKUP_MAGIC.len()].copy_from_slice(BACKUP_MAGIC);
        let mut offset = BACKUP_MAGIC.len();
        buffer[offset..offset + 4].copy_from_slice(&(entries.len() as i32).to_le_bytes());
        offset += 4;

        for (index, entry) in entries.iter().enumerate() {
            buffer[offset..offset + 4].copy_from_slice(&entry.adapter_index.to_le_bytes());
            offset += 4;
            buffer[offset..offset + 4].copy_from_slice(&entry.display_index.to_le_bytes());
            offset += 4;
            let identity_bytes = encoded_identities[index];
            buffer[offset..offset + 4]
                .copy_from_slice(&(identity_bytes.len() as i32).to_le_bytes());
            offset += 4;
            buffer[offset..offset + identity_bytes.len()].copy_from_slice(identity_bytes);
            offset += identity_bytes.len();
            write_gamut(
                &mut buffer[offset..offset + SAVED_GAMUT_LENGTH],
                &entry.original,
            );
            offset += SAVED_GAMUT_LENGTH;
        }
        Ok(buffer)
    }

    fn try_deserialize_backup(bytes: &[u8]) -> Option<Vec<SavedDisplay>> {
        let header_size = BACKUP_MAGIC.len() + 4;
        if bytes.len() < header_size || &bytes[..BACKUP_MAGIC.len()] != BACKUP_MAGIC {
            return None;
        }
        let count = read_i32_le(bytes, BACKUP_MAGIC.len());
        if !(0..=MAX_BACKUP_ENTRIES as i32).contains(&count) {
            return None;
        }
        let mut offset = header_size;
        let mut keys = HashSet::new();
        let mut entries = Vec::new();
        for _ in 0..count {
            if bytes.len().saturating_sub(offset) < 12 {
                return None;
            }
            let adapter_index = read_i32_le(bytes, offset);
            offset += 4;
            let display_index = read_i32_le(bytes, offset);
            offset += 4;
            let identity_length = read_i32_le(bytes, offset);
            offset += 4;
            if !(0..=MAX_IDENTITY_BYTES as i32).contains(&identity_length) {
                return None;
            }
            let identity_length = identity_length as usize;
            if bytes.len().saturating_sub(offset) < identity_length + SAVED_GAMUT_LENGTH {
                return None;
            }
            let identity = std::str::from_utf8(&bytes[offset..offset + identity_length])
                .ok()?
                .to_string();
            offset += identity_length;
            let original = read_gamut(&bytes[offset..offset + SAVED_GAMUT_LENGTH]);
            offset += SAVED_GAMUT_LENGTH;
            if !keys.insert((adapter_index, display_index)) {
                return None;
            }
            entries.push(SavedDisplay {
                adapter_index,
                display_index,
                identity,
                original,
            });
        }
        if offset != bytes.len() {
            return None;
        }
        Some(entries)
    }

    fn write_backup_atomically(path: &Path, entries: &[SavedDisplay]) -> Result<(), String> {
        let bytes = serialize_backup(entries)?;
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        }
        static TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nonce = format!(
            "{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "amd-adl-whitepoint.bin".to_string());
        let temp_path = path.with_file_name(format!("{file_name}.{nonce}.tmp"));
        let result = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temp_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temp_path, path)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp_path);
        }
        result.map_err(|error| error.to_string())
    }

    fn select_remap_key_for_display(
        saved: &BTreeMap<(i32, i32), SavedDisplay>,
        display: &EnumeratedDisplay,
        current_display_keys: &HashSet<(i32, i32)>,
    ) -> Option<(i32, i32)> {
        if display.identity.is_empty() {
            return None;
        }
        let own_key = (display.adapter_index, display.display_index);
        for (key, entry) in saved {
            if *key == own_key
                || entry.identity.is_empty()
                || current_display_keys.contains(key)
                || entry.identity != display.identity
            {
                continue;
            }
            // A key occupied by another current display belongs to that
            // display even when both monitors report the same identity.
            return Some(*key);
        }
        None
    }

    fn select_saved_keys_to_keep_for_apply(
        saved: &BTreeMap<(i32, i32), SavedDisplay>,
        targets: &[EnumeratedDisplay],
        current_display_keys: &HashSet<(i32, i32)>,
    ) -> HashSet<(i32, i32)> {
        let mut keep = HashSet::new();
        // Track claimed remap keys so two identical-identity displays never
        // share one backup.
        let mut claimed = current_display_keys.clone();
        for target in targets {
            let key = (target.adapter_index, target.display_index);
            if let Some(same_index) = saved.get(&key) {
                if identity_compatible(&same_index.identity, &target.identity) {
                    keep.insert(key);
                    claimed.insert(key);
                }
                continue;
            }
            if let Some(remap_key) = select_remap_key_for_display(saved, target, &claimed) {
                keep.insert(remap_key);
                claimed.insert(remap_key);
            }
        }
        keep
    }

    fn find_saved_key_for_display(
        saved: &BTreeMap<(i32, i32), SavedDisplay>,
        display: &EnumeratedDisplay,
    ) -> Option<(i32, i32)> {
        let key = (display.adapter_index, display.display_index);
        if let Some(same_index) = saved.get(&key) {
            return identity_compatible(&same_index.identity, &display.identity).then_some(key);
        }
        if !display.identity.is_empty() {
            for (saved_key, entry) in saved {
                if !entry.identity.is_empty() && entry.identity == display.identity {
                    return Some(*saved_key);
                }
            }
        }
        None
    }

    #[cfg(windows)]
    mod runtime {
        use super::*;
        use std::collections::BTreeMap;
        use std::ffi::c_void;
        use std::ptr;
        use std::time::{Duration, Instant};

        use windows::Win32::Foundation::{FreeLibrary, HMODULE};
        use windows::Win32::System::LibraryLoader::LoadLibraryW;
        use windows::core::PCWSTR;

        type AdlMemoryAlloc = extern "C" fn(i32) -> *mut c_void;
        type AdlMainControlCreateFn = unsafe extern "C" fn(AdlMemoryAlloc, i32) -> i32;
        type AdlMainControlDestroyFn = unsafe extern "C" fn() -> i32;
        type AdlAdapterNumberOfAdaptersGetFn = unsafe extern "C" fn(*mut i32) -> i32;
        type AdlAdapterAdapterInfoGetFn = unsafe extern "C" fn(*mut u8, i32) -> i32;
        type AdlDisplayDisplayInfoGetFn =
            unsafe extern "C" fn(i32, *mut i32, *mut *mut c_void, i32) -> i32;
        type AdlDisplayGamutCapsFn = unsafe extern "C" fn(i32, i32, i32, *mut AdlGamutInfo) -> i32;
        type AdlDisplayGamutGetFn = unsafe extern "C" fn(i32, i32, i32, *mut AdlGamutData) -> i32;
        type AdlDisplayGamutSetFn = unsafe extern "C" fn(i32, i32, i32, *mut AdlGamutData) -> i32;

        struct AdlState {
            saved_originals: BTreeMap<(i32, i32), SavedDisplay>,
            persisted_loaded: bool,
            probed_permanently: bool,
            last_transient_probe: Option<Instant>,
            available: bool,
        }

        impl AdlState {
            fn new() -> Self {
                Self {
                    saved_originals: BTreeMap::new(),
                    persisted_loaded: false,
                    probed_permanently: false,
                    last_transient_probe: None,
                    available: false,
                }
            }
        }

        fn adl_state() -> &'static Mutex<AdlState> {
            static STATE: OnceLock<Mutex<AdlState>> = OnceLock::new();
            STATE.get_or_init(|| Mutex::new(AdlState::new()))
        }

        fn backup_path() -> PathBuf {
            local_data_dir().join("amd-adl-whitepoint.bin")
        }

        extern "C" fn adl_alloc_callback(size: i32) -> *mut c_void {
            use windows::Win32::System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapAlloc};
            if size <= 0 {
                return ptr::null_mut();
            }
            unsafe {
                match GetProcessHeap() {
                    Ok(heap) => HeapAlloc(heap, HEAP_FLAGS(0), size as usize),
                    Err(_) => ptr::null_mut(),
                }
            }
        }

        fn heap_free(pointer: *mut c_void) {
            use windows::Win32::System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapFree};
            if pointer.is_null() {
                return;
            }
            unsafe {
                if let Ok(heap) = GetProcessHeap() {
                    let _ = HeapFree(heap, HEAP_FLAGS(0), Some(pointer.cast_const()));
                }
            }
        }

        struct AdlSession {
            module: HMODULE,
            destroy: AdlMainControlDestroyFn,
            number_of_adapters_get: AdlAdapterNumberOfAdaptersGetFn,
            adapter_info_get: AdlAdapterAdapterInfoGetFn,
            display_info_get: AdlDisplayDisplayInfoGetFn,
            gamut_caps: AdlDisplayGamutCapsFn,
            gamut_get: AdlDisplayGamutGetFn,
            gamut_set: AdlDisplayGamutSetFn,
        }

        impl Drop for AdlSession {
            fn drop(&mut self) {
                let _ = unsafe { (self.destroy)() };
                let _ = unsafe { FreeLibrary(self.module) };
            }
        }

        impl AdlSession {
            fn number_of_adapters_get(&self) -> Result<i32, i32> {
                let mut count = 0i32;
                let status = unsafe { (self.number_of_adapters_get)(&mut count) };
                if status == ADL_OK {
                    Ok(count)
                } else {
                    Err(status)
                }
            }

            fn adapter_info_get(&self, buffer: &mut [u8]) -> i32 {
                unsafe { (self.adapter_info_get)(buffer.as_mut_ptr(), buffer.len() as i32) }
            }

            fn display_info_get(&self, adapter_index: i32) -> Result<(i32, *mut c_void), i32> {
                let mut count = 0i32;
                let mut pointer: *mut c_void = ptr::null_mut();
                let status =
                    unsafe { (self.display_info_get)(adapter_index, &mut count, &mut pointer, 0) };
                if status == ADL_OK {
                    Ok((count, pointer))
                } else {
                    Err(status)
                }
            }

            fn gamut_caps(
                &self,
                adapter_index: i32,
                display_index: i32,
                gamut_ref: i32,
            ) -> Result<AdlGamutInfo, i32> {
                let mut caps = AdlGamutInfo::default();
                let status = unsafe {
                    (self.gamut_caps)(adapter_index, display_index, gamut_ref, &mut caps)
                };
                if status == ADL_OK {
                    Ok(caps)
                } else {
                    Err(status)
                }
            }

            fn gamut_get(
                &self,
                adapter_index: i32,
                display_index: i32,
                gamut_ref: i32,
            ) -> (i32, AdlGamutData) {
                let mut data = AdlGamutData::default();
                let status =
                    unsafe { (self.gamut_get)(adapter_index, display_index, gamut_ref, &mut data) };
                (status, data)
            }

            fn gamut_set(
                &self,
                adapter_index: i32,
                display_index: i32,
                gamut_ref: i32,
                data: &mut AdlGamutData,
            ) -> i32 {
                unsafe { (self.gamut_set)(adapter_index, display_index, gamut_ref, data) }
            }
        }

        fn try_open_session() -> Result<AdlSession, (OpenFailure, String)> {
            let Some(system_dir) = system_directory() else {
                return Err((
                    OpenFailure::LibraryAbsent,
                    "system directory unavailable".to_string(),
                ));
            };
            let mut module = None;
            for dll_name in ["atiadlxx.dll", "atiadlxy.dll"] {
                let full_path = system_dir.join(dll_name);
                let path_text = full_path.to_string_lossy();
                let wide_path = crate::win::wide(&path_text);
                if let Ok(handle) = unsafe { LoadLibraryW(PCWSTR(wide_path.as_ptr())) } {
                    module = Some(handle);
                    break;
                }
            }
            let Some(module) = module else {
                return Err((
                    OpenFailure::LibraryAbsent,
                    "atiadlxx/atiadlxy absent".to_string(),
                ));
            };

            macro_rules! required {
                ($name:literal, $ty:ty) => {
                    match unsafe { resolve_export::<$ty>(module, $name) } {
                        Some(function) => function,
                        None => {
                            let _ = unsafe { FreeLibrary(module) };
                            return Err((
                                OpenFailure::ExportsMissing,
                                format!("required ADL export missing: {}", $name),
                            ));
                        }
                    }
                };
            }

            let destroy = required!("ADL_Main_Control_Destroy", AdlMainControlDestroyFn);
            let number_of_adapters_get = required!(
                "ADL_Adapter_NumberOfAdapters_Get",
                AdlAdapterNumberOfAdaptersGetFn
            );
            let adapter_info_get =
                required!("ADL_Adapter_AdapterInfo_Get", AdlAdapterAdapterInfoGetFn);
            let display_info_get =
                required!("ADL_Display_DisplayInfo_Get", AdlDisplayDisplayInfoGetFn);
            let gamut_caps = required!("ADL_Display_Gamut_Caps", AdlDisplayGamutCapsFn);
            let gamut_get = required!("ADL_Display_Gamut_Get", AdlDisplayGamutGetFn);
            let gamut_set = required!("ADL_Display_Gamut_Set", AdlDisplayGamutSetFn);
            let create = required!("ADL_Main_Control_Create", AdlMainControlCreateFn);

            let status = unsafe { create(adl_alloc_callback, 1) };
            if status != ADL_OK {
                let _ = unsafe { FreeLibrary(module) };
                return Err((
                    OpenFailure::InitializationFailed,
                    format!("ADL_Main_Control_Create failed (status {status})"),
                ));
            }

            Ok(AdlSession {
                module,
                destroy,
                number_of_adapters_get,
                adapter_info_get,
                display_info_get,
                gamut_caps,
                gamut_get,
                gamut_set,
            })
        }

        fn enumerate_displays(session: &AdlSession) -> Enumeration {
            let mut result = Enumeration::new();
            let adapter_count = match session.number_of_adapters_get() {
                Ok(count) if count > 0 => count,
                Ok(_) => {
                    result.detail = "adapters=0".to_string();
                    return result;
                }
                Err(_) => {
                    result.detail = "adapters=0".to_string();
                    return result;
                }
            };

            let mut adapter_buffer = vec![0u8; adapter_count as usize * ADAPTER_INFO_SIZE];
            for index in 0..adapter_count as usize {
                let offset = index * ADAPTER_INFO_SIZE;
                adapter_buffer[offset..offset + 4]
                    .copy_from_slice(&(ADAPTER_INFO_SIZE as i32).to_le_bytes());
            }
            if session.adapter_info_get(&mut adapter_buffer) != ADL_OK {
                result.detail = "adapter info failed".to_string();
                return result;
            }

            let mut mapped_count = 0i32;
            let mut complete = true;
            let mut seen = HashSet::new();
            let mut caps = CapsAccumulator::default();
            for index in 0..adapter_count as usize {
                let adapter_offset = index * ADAPTER_INFO_SIZE;
                let adapter_index =
                    read_i32_le(&adapter_buffer, adapter_offset + ADAPTER_INDEX_OFFSET);
                let adapter_name = read_fixed_ansi_string(
                    &adapter_buffer,
                    adapter_offset + ADAPTER_NAME_OFFSET,
                    FIXED_STRING_LENGTH,
                );
                let adapter_pnp = read_fixed_ansi_string(
                    &adapter_buffer,
                    adapter_offset + ADAPTER_PNP_STRING_OFFSET,
                    FIXED_STRING_LENGTH,
                );
                let adapter_key = if !adapter_pnp.is_empty() {
                    adapter_pnp
                } else {
                    adapter_name
                };

                let (display_count, display_info_ptr) =
                    match session.display_info_get(adapter_index) {
                        Ok(value) => value,
                        Err(_) => {
                            complete = false;
                            continue;
                        }
                    };
                if display_info_ptr.is_null() || display_count <= 0 {
                    if display_count > 0 {
                        complete = false;
                    }
                    if !display_info_ptr.is_null() {
                        heap_free(display_info_ptr);
                    }
                    continue;
                }
                let Some(byte_len) = (display_count as usize).checked_mul(DISPLAY_INFO_SIZE) else {
                    heap_free(display_info_ptr);
                    complete = false;
                    continue;
                };
                let display_buffer = unsafe {
                    std::slice::from_raw_parts(display_info_ptr.cast::<u8>(), byte_len).to_vec()
                };
                for display in 0..display_count as usize {
                    let offset = display * DISPLAY_INFO_SIZE;
                    if offset + DISPLAY_INFO_SIZE > display_buffer.len() {
                        break;
                    }
                    let info_value =
                        read_i32_le(&display_buffer, offset + DISPLAY_INFO_VALUE_OFFSET);
                    let logical_adapter = read_i32_le(
                        &display_buffer,
                        offset + DISPLAY_LOGICAL_ADAPTER_INDEX_OFFSET,
                    );
                    let logical_display =
                        read_i32_le(&display_buffer, offset + DISPLAY_LOGICAL_INDEX_OFFSET);
                    if (info_value & DISPLAY_INFO_MAPPED_FLAG) == 0
                        || logical_adapter != adapter_index
                    {
                        continue;
                    }
                    mapped_count += 1;
                    if !seen.insert((adapter_index, logical_display)) {
                        continue;
                    }
                    let display_name = read_fixed_ansi_string(
                        &display_buffer,
                        offset + DISPLAY_NAME_OFFSET,
                        FIXED_STRING_LENGTH,
                    );
                    let manufacturer = read_fixed_ansi_string(
                        &display_buffer,
                        offset + DISPLAY_MANUFACTURER_OFFSET,
                        FIXED_STRING_LENGTH,
                    );
                    let connector = read_i32_le(&display_buffer, offset + DISPLAY_CONNECTOR_OFFSET);
                    let identity = build_display_identity(
                        &adapter_key,
                        &display_name,
                        &manufacturer,
                        connector,
                    );

                    let mut capable = false;
                    match session.gamut_caps(adapter_index, logical_display, GAMUT_REF_DESTINATION)
                    {
                        Ok(display_caps) => {
                            caps.record(display_caps);
                            capable = supports_custom_white_point(
                                display_caps.supported_gamut_space,
                                display_caps.supported_white_point,
                            );
                        }
                        Err(_) => {
                            result.capability_known = false;
                        }
                    }
                    let enumerated = EnumeratedDisplay {
                        adapter_index,
                        display_index: logical_display,
                        identity,
                        capable,
                    };
                    result.displays.push(enumerated.clone());
                    if capable {
                        result.capable_displays.push(enumerated);
                    }
                }
                heap_free(display_info_ptr);
            }

            result.mapped_count = mapped_count;
            result.complete = complete && mapped_count > 0 && !result.displays.is_empty();
            let detail = format!("adapters={adapter_count}, mapped={mapped_count}");
            result.detail = match caps.summary() {
                Some(caps_text) => format!("{detail}, {caps_text}"),
                None => detail,
            };
            result
        }

        fn probe_fresh() -> (ProbeStatus, String) {
            let session = match try_open_session() {
                Ok(session) => session,
                Err((failure, error)) => {
                    let status = if is_permanent_open_failure(failure) {
                        ProbeStatus::PermanentUnavailable
                    } else {
                        ProbeStatus::TransientFailure
                    };
                    return (status, error);
                }
            };
            let enumeration = enumerate_displays(&session);
            let available = !enumeration.capable_displays.is_empty();
            let summary = if available {
                format!(
                    "supported displays={} ({})",
                    enumeration.capable_displays.len(),
                    enumeration.detail
                )
            } else {
                format!("no capable display ({})", enumeration.detail)
            };
            let status = if available {
                ProbeStatus::Available
            } else {
                ProbeStatus::NoCapableDisplay
            };
            (status, summary)
        }

        fn probe_locked(state: &mut AdlState) {
            let (status, _) = probe_fresh();
            state.available = status == ProbeStatus::Available;
            if matches!(
                status,
                ProbeStatus::Available | ProbeStatus::PermanentUnavailable
            ) {
                state.probed_permanently = true;
                state.last_transient_probe = None;
            } else {
                state.probed_permanently = false;
                state.last_transient_probe = Some(Instant::now());
            }
        }

        fn ensure_backup_loaded_locked(state: &mut AdlState) {
            if state.persisted_loaded {
                return;
            }
            let path = backup_path();
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    state.persisted_loaded = true;
                    return;
                }
                Err(_) => return,
            };
            let Some(entries) = try_deserialize_backup(&bytes) else {
                return;
            };
            for entry in entries {
                let key = (entry.adapter_index, entry.display_index);
                state.saved_originals.entry(key).or_insert(entry);
            }
            state.persisted_loaded = true;
        }

        fn persist_backup_locked(state: &mut AdlState) -> bool {
            if state.saved_originals.is_empty() {
                return match std::fs::remove_file(backup_path()) {
                    Ok(()) => true,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                    Err(_) => false,
                };
            }
            let entries: Vec<SavedDisplay> = state.saved_originals.values().cloned().collect();
            write_backup_atomically(&backup_path(), &entries).is_ok()
        }

        fn verify_applied_readback(
            session: &AdlSession,
            adapter_index: i32,
            display_index: i32,
            target: &AdlGamutData,
        ) -> (bool, i32, AdlGamutData) {
            let (status, readback) =
                session.gamut_get(adapter_index, display_index, GAMUT_REF_SOURCE);
            (
                status == ADL_OK
                    && matches_white_point(target, &readback, WHITE_POINT_READBACK_TOLERANCE),
                status,
                readback,
            )
        }

        fn ensure_original_backup_locked(
            state: &mut AdlState,
            session: &AdlSession,
            display: &EnumeratedDisplay,
            current_display_keys: &HashSet<(i32, i32)>,
        ) -> bool {
            let key = (display.adapter_index, display.display_index);
            if let Some(same_index) = state.saved_originals.get(&key) {
                if identity_compatible(&same_index.identity, &display.identity) {
                    return true;
                }
                // An unpruned entry from another panel at this index must not
                // be adopted as this display's original.
                return false;
            }

            if let Some(old_key) =
                select_remap_key_for_display(&state.saved_originals, display, current_display_keys)
            {
                if let Some(old) = state.saved_originals.remove(&old_key) {
                    let identity = if !old.identity.is_empty() {
                        old.identity
                    } else {
                        display.identity.clone()
                    };
                    state.saved_originals.insert(
                        key,
                        SavedDisplay {
                            adapter_index: display.adapter_index,
                            display_index: display.display_index,
                            identity,
                            original: old.original,
                        },
                    );
                    let _ = persist_backup_locked(state);
                    return true;
                }
            }

            let (get_status, current) = session.gamut_get(
                display.adapter_index,
                display.display_index,
                GAMUT_REF_SOURCE,
            );
            if get_status != ADL_OK {
                return false;
            }
            state.saved_originals.insert(
                key,
                SavedDisplay {
                    adapter_index: display.adapter_index,
                    display_index: display.display_index,
                    identity: display.identity.clone(),
                    original: current,
                },
            );
            if !persist_backup_locked(state) {
                state.saved_originals.remove(&key);
                return false;
            }
            true
        }

        fn restore_pending_with_session_locked(
            state: &mut AdlState,
            session: &AdlSession,
            enumeration: &Enumeration,
            keep_saved_keys: Option<&HashSet<(i32, i32)>>,
        ) -> bool {
            if state.saved_originals.is_empty() {
                return true;
            }
            let saved: Vec<SavedDisplay> = match keep_saved_keys {
                Some(keys) if !keys.is_empty() => state
                    .saved_originals
                    .iter()
                    .filter(|(key, _)| !keys.contains(key))
                    .map(|(_, entry)| entry.clone())
                    .collect(),
                _ => state.saved_originals.values().cloned().collect(),
            };
            if saved.is_empty() {
                return true;
            }
            let current: Vec<DisplayRef> = enumeration
                .displays
                .iter()
                .map(|display| DisplayRef {
                    adapter_index: display.adapter_index,
                    display_index: display.display_index,
                    identity: display.identity.clone(),
                })
                .collect();
            let matches = match_backup_displays(&saved, &current, enumeration.complete);
            let mut restored_keys = Vec::new();
            let mut all_ok = true;

            for matching in matches {
                let saved_key = (matching.saved.adapter_index, matching.saved.display_index);
                match matching.kind {
                    BackupMatchKind::Matched => {
                        let mut data = matching.saved.original;
                        let status = session.gamut_set(
                            matching.current.adapter_index,
                            matching.current.display_index,
                            GAMUT_REF_SOURCE,
                            &mut data,
                        );
                        let (verified, _, _) = verify_applied_readback(
                            session,
                            matching.current.adapter_index,
                            matching.current.display_index,
                            &matching.saved.original,
                        );
                        if status == ADL_OK && verified {
                            restored_keys.push(saved_key);
                        } else {
                            all_ok = false;
                        }
                    }
                    BackupMatchKind::Stale => {
                        restored_keys.push(saved_key);
                    }
                    BackupMatchKind::Unknown => {
                        all_ok = false;
                    }
                }
            }

            for key in &restored_keys {
                state.saved_originals.remove(key);
            }
            if !restored_keys.is_empty() {
                let _ = persist_backup_locked(state);
            }
            all_ok
        }

        fn try_restore_display_locked(
            state: &mut AdlState,
            session: &AdlSession,
            display: &EnumeratedDisplay,
        ) -> bool {
            let Some(saved_key) = find_saved_key_for_display(&state.saved_originals, display)
            else {
                return false;
            };
            let Some(saved) = state.saved_originals.get(&saved_key) else {
                return false;
            };
            let mut data = saved.original;
            let status = session.gamut_set(
                display.adapter_index,
                display.display_index,
                GAMUT_REF_SOURCE,
                &mut data,
            );
            let (verified, _, _) = verify_applied_readback(
                session,
                display.adapter_index,
                display.display_index,
                &saved.original,
            );
            if status != ADL_OK || !verified {
                return false;
            }
            state.saved_originals.remove(&saved_key);
            true
        }

        pub fn is_available() -> bool {
            let mut state = lock_unpoisoned(adl_state());
            if state.probed_permanently {
                return state.available;
            }
            if let Some(last) = state.last_transient_probe {
                if last.elapsed() < Duration::from_millis(TRANSIENT_PROBE_RETRY_MS) {
                    return false;
                }
            }
            probe_locked(&mut state);
            state.available
        }

        pub fn probe_diagnostics() -> (bool, String) {
            let _state = lock_unpoisoned(adl_state());
            let (status, summary) = probe_fresh();
            (status == ProbeStatus::Available, summary)
        }

        pub fn apply(temperature: EyeCareTemperature) -> AmdAdlResult {
            if display::is_advanced_color_enabled() {
                return AmdAdlResult {
                    outcome: AmdAdlOutcome::HdrActive,
                    displays: 0,
                };
            }
            let (red, green, blue) = crate::eyecare::gains(temperature);
            let (wp_x, wp_y) = compute_white_point_10000(red, green, blue);
            let target = build_white_point_gamut_data(wp_x, wp_y);

            let mut state = lock_unpoisoned(adl_state());
            ensure_backup_loaded_locked(&mut state);
            let session = match try_open_session() {
                Ok(session) => session,
                Err(_) => {
                    return AmdAdlResult {
                        outcome: AmdAdlOutcome::Failed,
                        displays: 0,
                    };
                }
            };
            let enumeration = enumerate_displays(&session);
            if enumeration.capable_displays.is_empty() {
                let outcome = if enumeration.complete
                    && enumeration.mapped_count > 0
                    && enumeration.capability_known
                {
                    AmdAdlOutcome::Unavailable
                } else {
                    AmdAdlOutcome::NoDisplay
                };
                return AmdAdlResult {
                    outcome,
                    displays: 0,
                };
            }

            let current_display_keys: HashSet<(i32, i32)> = enumeration
                .displays
                .iter()
                .map(|display| (display.adapter_index, display.display_index))
                .collect();
            if !state.saved_originals.is_empty() {
                let keep_keys = select_saved_keys_to_keep_for_apply(
                    &state.saved_originals,
                    &enumeration.capable_displays,
                    &current_display_keys,
                );
                let _ = restore_pending_with_session_locked(
                    &mut state,
                    &session,
                    &enumeration,
                    Some(&keep_keys),
                );
            }

            let mut applied = 0i32;
            for display in &enumeration.capable_displays {
                if !ensure_original_backup_locked(
                    &mut state,
                    &session,
                    display,
                    &current_display_keys,
                ) {
                    continue;
                }
                let mut data = target;
                let set_status = session.gamut_set(
                    display.adapter_index,
                    display.display_index,
                    GAMUT_REF_SOURCE,
                    &mut data,
                );
                if set_status != ADL_OK {
                    continue;
                }
                let (verified, _, _) = verify_applied_readback(
                    &session,
                    display.adapter_index,
                    display.display_index,
                    &target,
                );
                if !verified {
                    // A driver may accept the call but leave the display changed;
                    // put the saved original back so it is never left tinted untracked.
                    if try_restore_display_locked(&mut state, &session, display) {
                        let _ = persist_backup_locked(&mut state);
                    }
                    continue;
                }
                applied += 1;
            }

            if applied > 0 {
                AmdAdlResult {
                    outcome: AmdAdlOutcome::Applied,
                    displays: applied,
                }
            } else {
                AmdAdlResult {
                    outcome: AmdAdlOutcome::Failed,
                    displays: 0,
                }
            }
        }

        pub fn restore() -> bool {
            let mut state = lock_unpoisoned(adl_state());
            ensure_backup_loaded_locked(&mut state);
            if state.saved_originals.is_empty() {
                return true;
            }
            let session = match try_open_session() {
                Ok(session) => session,
                Err(_) => return false,
            };
            let enumeration = enumerate_displays(&session);
            restore_pending_with_session_locked(&mut state, &session, &enumeration, None)
        }

        pub fn has_pending_originals() -> bool {
            let mut state = lock_unpoisoned(adl_state());
            ensure_backup_loaded_locked(&mut state);
            !state.saved_originals.is_empty()
        }
    }

    #[cfg(windows)]
    pub use runtime::{
        apply as amd_adl_apply, has_pending_originals as amd_adl_has_pending_originals,
        is_available as amd_adl_is_available, probe_diagnostics as amd_adl_probe_diagnostics,
        restore as amd_adl_restore,
    };

    #[cfg(not(windows))]
    pub fn amd_adl_is_available() -> bool {
        false
    }

    #[cfg(not(windows))]
    pub fn amd_adl_probe_diagnostics() -> (bool, String) {
        (false, "AMD ADL is unavailable on this platform".to_string())
    }

    #[cfg(not(windows))]
    pub fn amd_adl_apply(_temperature: EyeCareTemperature) -> AmdAdlResult {
        AmdAdlResult {
            outcome: AmdAdlOutcome::Unavailable,
            displays: 0,
        }
    }

    #[cfg(not(windows))]
    pub fn amd_adl_restore() -> bool {
        false
    }

    #[cfg(not(windows))]
    pub fn amd_adl_has_pending_originals() -> bool {
        false
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn sample_gamut(value: i32) -> AdlGamutData {
            AdlGamutData {
                feature: 1,
                predefined_gamut: 8,
                predefined_white_point: 0,
                white_point_x: value,
                white_point_y: value + 1,
                red_x: 1,
                red_y: 2,
                green_x: 3,
                green_y: 4,
                blue_x: 5,
                blue_y: 6,
            }
        }

        #[test]
        fn white_point_chromaticity_math() {
            assert_eq!(compute_white_point_10000(1.0, 1.0, 1.0), (3127, 3290));
            assert_eq!(compute_white_point_10000(0.0, 0.0, 0.0), (3127, 3290));
            assert_eq!(compute_white_point_10000(f64::NAN, 1.0, 1.0), (3127, 3290));
            let warm = compute_white_point_10000(1.0, 1.0, 0.819);
            let cool = compute_white_point_10000(1.0, 1.0, 0.9685);
            // Less blue moves y/x upward, i.e. a warmer CIE chromaticity.
            assert!(warm.0 > 0 && warm.1 > 0);
            assert!(warm.0 != cool.0 || warm.1 != cool.1);
        }

        #[test]
        fn custom_white_point_capability_bits() {
            assert!(supports_custom_white_point(0x08, 0x10));
            assert!(supports_custom_white_point(0xFF, 0xFF));
            assert!(!supports_custom_white_point(0x00, 0x10));
            assert!(!supports_custom_white_point(0x08, 0x00));
        }

        #[test]
        fn white_point_readback_tolerance() {
            let expected = build_white_point_gamut_data(3100, 3200);
            let within = build_white_point_gamut_data(3102, 3198);
            assert!(matches_white_point(&expected, &within, 2));
            let outside_x = build_white_point_gamut_data(3103, 3200);
            assert!(!matches_white_point(&expected, &outside_x, 2));
            let outside_y = build_white_point_gamut_data(3100, 3197);
            assert!(!matches_white_point(&expected, &outside_y, 2));
            let wrong_feature = AdlGamutData {
                feature: 2,
                ..expected
            };
            assert!(!matches_white_point(&expected, &wrong_feature, 2));
            let wrong_gamut = AdlGamutData {
                predefined_gamut: 0,
                ..expected
            };
            assert!(!matches_white_point(&expected, &wrong_gamut, 2));
        }

        #[test]
        fn fixed_ansi_string_parsing() {
            let mut buffer = vec![0u8; 16];
            buffer[..4].copy_from_slice(b" EP1");
            buffer[4] = 0;
            assert_eq!(read_fixed_ansi_string(&buffer, 0, 16), "EP1");
            buffer[0] = 0x01;
            buffer[1] = b'A';
            buffer[2] = b' ';
            buffer[3] = b'B';
            buffer[4] = 0;
            assert_eq!(read_fixed_ansi_string(&buffer, 0, 16), "A B");
            assert_eq!(read_fixed_ansi_string(&buffer, 100, 16), "");
            assert_eq!(read_fixed_ansi_string(&buffer, 0, 0), "");
        }

        #[test]
        fn display_identity_format() {
            assert_eq!(
                build_display_identity(" pci\\1 ", " Monitor ", " HONOR ", 3),
                "pci\\1|Monitor|HONOR|c3"
            );
            assert_eq!(build_display_identity("key", "", "  ", 0), "");
        }

        #[test]
        fn backup_serialization_round_trip_and_validation() {
            let entries = vec![
                SavedDisplay {
                    adapter_index: 0,
                    display_index: 1,
                    identity: "adapter|panel|maker|c1".to_string(),
                    original: sample_gamut(3000),
                },
                SavedDisplay {
                    adapter_index: 2,
                    display_index: 0,
                    identity: String::new(),
                    original: sample_gamut(-10),
                },
            ];
            let bytes = serialize_backup(&entries).unwrap();
            assert_eq!(&bytes[..8], b"ADLWP001");
            assert_eq!(try_deserialize_backup(&bytes), Some(entries.clone()));

            // Bad magic, count and truncation are rejected.
            let mut bad_magic = bytes.clone();
            bad_magic[0] = b'X';
            assert!(try_deserialize_backup(&bad_magic).is_none());
            let too_many = vec![entries[0].clone(); MAX_BACKUP_ENTRIES + 1];
            assert!(serialize_backup(&too_many).is_err());
            assert!(try_deserialize_backup(&bytes[..bytes.len() - 1]).is_none());

            // Duplicate keys are rejected.
            let duplicate = vec![entries[0].clone(), entries[0].clone()];
            let duplicate_bytes = serialize_backup(&duplicate).unwrap();
            assert!(try_deserialize_backup(&duplicate_bytes).is_none());
        }

        #[test]
        fn backup_display_matching_prefers_index_then_identity() {
            let saved = vec![
                SavedDisplay {
                    adapter_index: 0,
                    display_index: 0,
                    identity: "a|panel|maker|c1".to_string(),
                    original: sample_gamut(1),
                },
                SavedDisplay {
                    adapter_index: 0,
                    display_index: 1,
                    identity: "a|panel|maker|c2".to_string(),
                    original: sample_gamut(2),
                },
            ];
            let current = vec![
                DisplayRef {
                    adapter_index: 0,
                    display_index: 0,
                    identity: "a|panel|maker|c2".to_string(),
                },
                DisplayRef {
                    adapter_index: 5,
                    display_index: 4,
                    identity: "a|panel|maker|c1".to_string(),
                },
            ];
            let matches = match_backup_displays(&saved, &current, true);
            assert_eq!(matches.len(), 2);
            assert_eq!(matches[0].kind, BackupMatchKind::Matched);
            assert_eq!(matches[0].current.adapter_index, 5);
            assert_eq!(matches[1].kind, BackupMatchKind::Matched);
            assert_eq!(matches[1].current.display_index, 0);

            // An unmatched entry is dropped only when enumeration is complete
            // and all current identities are reliable.
            let stale_current = vec![DisplayRef {
                adapter_index: 0,
                display_index: 0,
                identity: "a|panel|maker|c1".to_string(),
            }];
            let stale = match_backup_displays(&saved, &stale_current, true);
            assert_eq!(stale[1].kind, BackupMatchKind::Stale);
            let unknown = match_backup_displays(&saved, &stale_current, false);
            assert_eq!(unknown[1].kind, BackupMatchKind::Unknown);
            let unnamed_current = vec![DisplayRef {
                adapter_index: 0,
                display_index: 0,
                identity: String::new(),
            }];
            let unknown_named = match_backup_displays(&saved, &unnamed_current, true);
            assert_eq!(unknown_named[1].kind, BackupMatchKind::Unknown);
        }

        #[test]
        fn apply_keeps_backups_for_target_displays_only() {
            let saved = BTreeMap::from([
                (
                    (0, 0),
                    SavedDisplay {
                        adapter_index: 0,
                        display_index: 0,
                        identity: "id-0".to_string(),
                        original: sample_gamut(1),
                    },
                ),
                (
                    (0, 1),
                    SavedDisplay {
                        adapter_index: 0,
                        display_index: 1,
                        identity: "id-1".to_string(),
                        original: sample_gamut(2),
                    },
                ),
                (
                    (0, 2),
                    SavedDisplay {
                        adapter_index: 0,
                        display_index: 2,
                        identity: "id-1".to_string(),
                        original: sample_gamut(3),
                    },
                ),
            ]);
            let targets = vec![EnumeratedDisplay {
                adapter_index: 0,
                display_index: 5,
                identity: "id-1".to_string(),
                capable: true,
            }];
            let current_keys = HashSet::from([(0, 5)]);
            let keep = select_saved_keys_to_keep_for_apply(&saved, &targets, &current_keys);
            // Remap picks the first saved entry matching the identity.
            assert_eq!(keep, HashSet::from([(0, 1)]));

            // An occupied current key is never stolen, even with equal identity.
            let occupied_keys = HashSet::from([(0, 1), (0, 5)]);
            let keep_occupied =
                select_saved_keys_to_keep_for_apply(&saved, &targets, &occupied_keys);
            assert_eq!(keep_occupied, HashSet::from([(0, 2)]));

            // Same-index incompatible backup is skipped, not re-used.
            let incompatible = vec![EnumeratedDisplay {
                adapter_index: 0,
                display_index: 0,
                identity: "different".to_string(),
                capable: true,
            }];
            let keep_incompatible = select_saved_keys_to_keep_for_apply(
                &saved,
                &incompatible,
                &HashSet::from([(0, 0)]),
            );
            assert!(keep_incompatible.is_empty());
            assert!(
                find_saved_key_for_display(
                    &saved,
                    &EnumeratedDisplay {
                        adapter_index: 0,
                        display_index: 0,
                        identity: "different".to_string(),
                        capable: true,
                    }
                )
                .is_none()
            );
        }
    }
}

pub use adl::{
    AmdAdlOutcome, AmdAdlResult, amd_adl_apply, amd_adl_has_pending_originals,
    amd_adl_is_available, amd_adl_probe_diagnostics, amd_adl_restore,
};

// ===========================================================================
// Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn identity_value(index: usize) -> f64 {
        build_identity_lut()[index]
    }

    #[test]
    fn identity_lut_has_correct_grid() {
        let lut = build_identity_lut();
        assert_eq!(lut.len(), LUT_VALUE_COUNT);
        assert_eq!(lut[0], 0.0);
        assert_eq!(lut[1], 0.0);
        assert_eq!(lut[2], 0.0);
        let last = lut.len() - 3;
        assert_eq!(lut[last], 1.0);
        assert_eq!(lut[last + 1], 1.0);
        assert_eq!(lut[last + 2], 1.0);
        // Every sample must be on the 17-point grid.
        for (index, value) in lut.iter().enumerate() {
            let scaled = value * 16.0;
            assert!((scaled - scaled.round()).abs() < 1e-9, "index {index}");
        }
    }

    #[test]
    fn primaries_to_xyz_matches_standard_srgb_matrix() {
        let matrix = primaries_to_xyz(
            (0.640, 0.330),
            (0.300, 0.600),
            (0.150, 0.060),
            (0.3127, 0.3290),
        )
        .unwrap();
        // Standard IEC 61966-2-1 RGB -> XYZ (D65) matrix.
        let expected = [
            [0.412391, 0.357584, 0.180481],
            [0.212639, 0.715169, 0.072192],
            [0.019331, 0.119195, 0.950532],
        ];
        for row in 0..3 {
            for column in 0..3 {
                assert!(
                    (matrix[row][column] - expected[row][column]).abs() < 2e-4,
                    "cell ({row},{column}) = {}",
                    matrix[row][column]
                );
            }
        }
    }

    #[test]
    fn analytic_mapping_of_matching_primaries_is_near_identity() {
        let srgb = color_space_mode(EyeCareColorSpace::Srgb).unwrap();
        let panel = primaries_to_xyz(
            (srgb.red_x, srgb.red_y),
            (srgb.green_x, srgb.green_y),
            (srgb.blue_x, srgb.blue_y),
            (srgb.white_x, srgb.white_y),
        )
        .unwrap();
        let lut = build_analytic_lut_with_primaries(EyeCareColorSpace::Srgb, &panel).unwrap();
        let identity = build_identity_lut();
        for (actual, expected) in lut.iter().zip(identity.iter()) {
            assert!((actual - expected).abs() < 1e-6);
        }
        assert!(analytic_mapping(EyeCareColorSpace::Native, &panel).is_none());
        // Non-2.2 target gamma adjusts the encoded values.
        let game = color_space_mode(EyeCareColorSpace::GamePro).unwrap();
        let game_panel = primaries_to_xyz(
            (game.red_x, game.red_y),
            (game.green_x, game.green_y),
            (game.blue_x, game.blue_y),
            (game.white_x, game.white_y),
        )
        .unwrap();
        let game_lut =
            build_analytic_lut_with_primaries(EyeCareColorSpace::GamePro, &game_panel).unwrap();
        // Mid-gray grid point (8, 8, 8): gamma 1.8 lifts the encoded value.
        let mid = (8 * 17 * 17 + 8 * 17 + 8) * 3;
        assert!(game_lut[mid] > identity[mid]);
    }

    #[test]
    fn availability_rules_and_order() {
        assert!(mode_availability_rule(
            EyeCareColorSpace::Native,
            false,
            false
        ));
        assert!(mode_availability_rule(EyeCareColorSpace::Srgb, true, false));
        assert!(mode_availability_rule(EyeCareColorSpace::Srgb, false, true));
        assert!(!mode_availability_rule(
            EyeCareColorSpace::Srgb,
            false,
            false
        ));
        assert_eq!(mode_index(EyeCareColorSpace::Native), -1);
        assert_eq!(mode_index(EyeCareColorSpace::Srgb), 0);
        assert_eq!(mode_index(EyeCareColorSpace::MagicVivid), 12);
        assert_eq!(profile_name(EyeCareColorSpace::Native), "HonorNative.icc");
        assert_eq!(
            profile_name(EyeCareColorSpace::Srgb),
            "Internet_and_Web.icc"
        );
        assert_eq!(
            profile_name(EyeCareColorSpace::MagicVivid),
            "MagicVivid.icc"
        );
        assert_eq!(color_space_modes().len(), 13);

        // Pure availability list keeps the C# overview ordering.
        let spaces = available_color_spaces_with(|index| index == 0, false);
        assert_eq!(
            spaces,
            vec![EyeCareColorSpace::Native, EyeCareColorSpace::Srgb]
        );
        let with_icc = available_color_spaces_with(|_| false, true);
        assert_eq!(with_icc.len(), 14);
        assert_eq!(with_icc[0], EyeCareColorSpace::Native);
        assert_eq!(with_icc[5], EyeCareColorSpace::Hdtv);
        assert_eq!(with_icc[9], EyeCareColorSpace::GraphicDesign);
        let none = available_color_spaces_with(|_| false, false);
        assert_eq!(none, vec![EyeCareColorSpace::Native]);
    }

    #[test]
    fn screen_mode_composition_uses_day_block_and_matrices() {
        let baseline = build_identity_lut();
        assert_eq!(
            compose_screen_mode_lut(&baseline, EyeCareColorMode::Off, 5),
            baseline
        );
        for hour in [0, 5, 23] {
            let lut = compose_screen_mode_lut(&baseline, EyeCareColorMode::Ebook, hour);
            assert_eq!(lut.len(), LUT_VALUE_COUNT);
            let matrix = ebook_matrix_for_hour(hour);
            for index in (0..lut.len()).step_by(3) {
                let r = baseline[index];
                let g = baseline[index + 1];
                let b = baseline[index + 2];
                let expected_r = (matrix[0] * r + matrix[1] * g + matrix[2] * b).clamp(0.0, 1.0);
                assert!((lut[index] - expected_r).abs() < 1e-12);
            }
        }
        assert_eq!(ebook_matrix_for_hour(-5), ebook_matrix_for_hour(0));
        assert_eq!(ebook_matrix_for_hour(100), ebook_matrix_for_hour(18));
        assert_eq!(ebook_matrix_for_hour(6), ebook_matrix_for_hour(11));
        assert_ne!(ebook_matrix_for_hour(5), ebook_matrix_for_hour(6));
        assert_ne!(ebook_matrix_for_hour(11), ebook_matrix_for_hour(12));
        assert_ne!(ebook_matrix_for_hour(17), ebook_matrix_for_hour(18));

        let comfort = compose_screen_mode_lut(&baseline, EyeCareColorMode::Comfort, 12);
        // The comfort matrix preserves white while desaturating colours.
        let white = comfort.len() - 3;
        assert!((comfort[white] - 1.0).abs() < 1e-6);
        assert!((comfort[white + 1] - 1.0).abs() < 1e-6);
        assert!((comfort[white + 2] - 1.0).abs() < 1e-6);
        // The pure red grid vertex (16, 0, 0) picks up desaturated green/blue.
        let red_index = (16 * 17 * 17) * 3;
        assert!(comfort[red_index + 1] > baseline[red_index + 1]);
        assert!(comfort[red_index + 2] > baseline[red_index + 2]);

        // The composed build agrees with the identity baseline for Native.
        let built = build_color_lut(EyeCareColorSpace::Native, EyeCareColorMode::Ebook, 12);
        assert_eq!(
            built,
            compose_screen_mode_lut(&baseline, EyeCareColorMode::Ebook, 12)
        );
        assert_eq!(identity_value(red_index), 1.0);
    }

    #[test]
    fn one_d_lut_evaluation_composes_eye_care_and_comfort() {
        assert_eq!(
            evaluate_one_d_lut(0.0, false, EyeCareTemperature::Standard, false),
            (0.0, 0.0, 0.0)
        );
        assert_eq!(
            evaluate_one_d_lut(1.0, false, EyeCareTemperature::Standard, false),
            (1.0, 1.0, 1.0)
        );
        let (r, g, b) = evaluate_one_d_lut(1.0, true, EyeCareTemperature::Warm, false);
        assert_eq!(r, 1.0);
        assert_eq!(g, 1.0);
        assert!((b - 0.819).abs() < 1e-12);
        let cool = evaluate_one_d_lut(1.0, true, EyeCareTemperature::Cool, false);
        assert!((cool.2 - 0.9685).abs() < 1e-12);
        let standard = evaluate_one_d_lut(1.0, true, EyeCareTemperature::Standard, false);
        assert!((standard.2 - 0.91024).abs() < 1e-12);

        let comfort = evaluate_one_d_lut(1.0, false, EyeCareTemperature::Standard, true);
        assert_eq!(comfort.0, 1.0);
        assert!((comfort.1 - 0.97990).abs() < 1e-12);
        assert!((comfort.2 - 0.96993).abs() < 1e-12);
        let combined = evaluate_one_d_lut(1.0, true, EyeCareTemperature::Warm, true);
        assert!((combined.2 - 0.96993 * 0.819).abs() < 1e-12);
        // Comfort applies the 2.02/2.2 gamma to the input.
        let half = evaluate_one_d_lut(0.5, false, EyeCareTemperature::Standard, true);
        let expected = 0.5f64.powf(2.02 / 2.2);
        assert!((half.0 - expected).abs() < 1e-12);
        // Out-of-range inputs are clamped at the end.
        let clamped = evaluate_one_d_lut(2.0, false, EyeCareTemperature::Standard, false);
        assert_eq!(clamped, (1.0, 1.0, 1.0));
        let negative = evaluate_one_d_lut(-1.0, false, EyeCareTemperature::Standard, false);
        assert_eq!(negative, (0.0, 0.0, 0.0));
    }

    #[test]
    fn pipeline_backup_encoding_round_trip() {
        let native = encode_pipeline_backup(&PipelineBackupState::Native);
        assert_eq!(native, vec![0u8]);
        assert_eq!(
            decode_pipeline_backup(&native),
            Some(PipelineBackupState::Native)
        );
        let values = vec![0.1, 0.2, 0.3, 1.0];
        let encoded = encode_pipeline_backup(&PipelineBackupState::Custom(values.clone()));
        assert_eq!(encoded.len(), 1 + values.len() * 8);
        assert_eq!(
            decode_pipeline_backup(&encoded),
            Some(PipelineBackupState::Custom(values))
        );
        assert_eq!(decode_pipeline_backup(&[]), None);
        assert_eq!(decode_pipeline_backup(&[2u8]), None);
        assert_eq!(decode_pipeline_backup(&[1, 0, 0]), None);
    }
}
