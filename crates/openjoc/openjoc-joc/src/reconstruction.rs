// pattern: Functional Core

use crate::{QuantMode, Slope};
use num_complex::Complex64;
use openjoc_qmf::Bands;
use std::{cmp::Ordering, fmt};

const QMF_SUBBANDS: usize = 64;
pub(crate) const MATRIX_TIMESLOTS: usize = 24;

#[derive(Clone, Copy, Debug)]
pub(crate) enum MatrixTiming {
    Conformance,
    SinglePrecision { previous_available: bool },
}

/// The eight parameter-band resolutions from TS 103 420 table 50.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JocBandCount {
    One,
    Three,
    Five,
    Seven,
    Nine,
    Twelve,
    Fifteen,
    TwentyThree,
}

impl JocBandCount {
    /// All allowed values, in table 50 signalling order.
    pub const ALL: [Self; 8] = [
        Self::One,
        Self::Three,
        Self::Five,
        Self::Seven,
        Self::Nine,
        Self::Twelve,
        Self::Fifteen,
        Self::TwentyThree,
    ];

    /// Returns the number of parameter bands.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Three => 3,
            Self::Five => 5,
            Self::Seven => 7,
            Self::Nine => 9,
            Self::Twelve => 12,
            Self::Fifteen => 15,
            Self::TwentyThree => 23,
        }
    }
}

impl TryFrom<u8> for JocBandCount {
    type Error = ReconstructionError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::One),
            3 => Ok(Self::Three),
            5 => Ok(Self::Five),
            7 => Ok(Self::Seven),
            9 => Ok(Self::Nine),
            12 => Ok(Self::Twelve),
            15 => Ok(Self::Fifteen),
            23 => Ok(Self::TwentyThree),
            value => Err(ReconstructionError::InvalidBandCount { count: value }),
        }
    }
}

/// Validation failures in the normative reconstruction stages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReconstructionError {
    InvalidBandCount { count: u8 },
    InvalidSubband { subband: u8 },
    InvalidChannel { index: u8, channel_count: u8 },
    InvalidChannelCount { count: usize },
    QuantizedValueOutOfRange { value: u16, steps: u16 },
    DimensionMismatch { context: &'static str },
    InvalidDataPointCount { count: usize },
    InvalidTimeslotCount { count: usize },
}

impl fmt::Display for ReconstructionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBandCount { count } => write!(formatter, "invalid JOC band count {count}"),
            Self::InvalidSubband { subband } => write!(formatter, "invalid QMF subband {subband}"),
            Self::InvalidChannel {
                index,
                channel_count,
            } => write!(
                formatter,
                "invalid channel index {index} for {channel_count} channels"
            ),
            Self::InvalidChannelCount { count } => {
                write!(formatter, "invalid channel count {count}")
            }
            Self::QuantizedValueOutOfRange { value, steps } => {
                write!(formatter, "quantized value {value} exceeds {steps} steps")
            }
            Self::DimensionMismatch { context } => {
                write!(formatter, "dimension mismatch in {context}")
            }
            Self::InvalidDataPointCount { count } => {
                write!(formatter, "invalid data point count {count}")
            }
            Self::InvalidTimeslotCount { count } => {
                write!(formatter, "invalid timeslot count {count}")
            }
        }
    }
}

impl std::error::Error for ReconstructionError {}

/// Output of clause 6.6.5, including the state carried into the next frame.
#[derive(Clone, Debug, PartialEq)]
pub struct InterpolatedMatrix {
    /// Matrix layout is `[timeslot][channel][subband]`.
    pub matrix: Vec<Vec<[f64; QMF_SUBBANDS]>>,
    /// Final data-point coefficients carried forward as the next frame's
    /// previous matrix, with layout `[channel][subband]`. The public field name
    /// is retained for compatibility; prefer [`Self::carry_forward_coefficients`].
    pub next_previous: Vec<[f64; QMF_SUBBANDS]>,
}

impl InterpolatedMatrix {
    /// Borrows the coefficients carried into the next frame, without copying
    /// or changing their `[channel][subband]` layout.
    #[must_use]
    pub fn carry_forward_coefficients(&self) -> &[[f64; QMF_SUBBANDS]] {
        &self.next_previous
    }
}

/// Differentially decodes sparse symbols into quantized coefficient matrices.
///
/// Based on clause 6.6.2 pseudocode 2, with zero gain on unselected channels.
/// The output layout is `[channel][band]`;
/// the coefficients still require dequantization.
///
/// # Errors
///
/// Returns [`ReconstructionError`] for invalid channels, dimensions, or symbols.
pub fn decode_sparse_coefficients(
    channel_count: u8,
    mode: QuantMode,
    initial_channel: u8,
    channel_deltas: &[u16],
    vector_symbols: &[u16],
) -> Result<Vec<Vec<u16>>, ReconstructionError> {
    if !matches!(channel_count, 5 | 7) {
        return Err(ReconstructionError::InvalidChannelCount {
            count: usize::from(channel_count),
        });
    }
    if initial_channel >= channel_count {
        return Err(ReconstructionError::InvalidChannel {
            index: initial_channel,
            channel_count,
        });
    }
    if vector_symbols.is_empty() || channel_deltas.len() + 1 != vector_symbols.len() {
        return Err(ReconstructionError::DimensionMismatch {
            context: "sparse differential data",
        });
    }
    let steps = mode.steps();
    validate_symbols(vector_symbols, steps)?;
    for &delta in channel_deltas {
        if delta >= u16::from(channel_count) {
            return Err(ReconstructionError::InvalidChannel {
                index: u8::try_from(delta).unwrap_or(u8::MAX),
                channel_count,
            });
        }
    }

    let bands = vector_symbols.len();
    let offset = match mode {
        QuantMode::Coarse96 => 50,
        QuantMode::Fine192 => 100,
    };
    let channels = usize::from(channel_count);
    let mut selected = usize::from(initial_channel);
    let mut matrix = vec![vec![steps / 2; bands]; channels];
    let mut previous_channel = None;
    for band in 0..bands {
        if band > 0 {
            selected = (selected + usize::from(channel_deltas[band - 1])) % channels;
        }
        // On a channel change the old matrix held offset in the previous band.
        let predictor = if previous_channel == Some(selected) {
            matrix[selected][band - 1]
        } else {
            offset
        };
        matrix[selected][band] = (predictor + vector_symbols[band]) % steps;
        previous_channel = Some(selected);
    }
    Ok(matrix)
}

/// Differentially decodes full-matrix symbols into quantized coefficients.
///
/// Applies clause 6.6.2 pseudocode 3. The output layout is `[channel][band]`;
/// the coefficients still require dequantization.
///
/// # Errors
///
/// Returns [`ReconstructionError`] for empty/ragged matrices or invalid symbols.
pub fn decode_full_coefficients(
    mode: QuantMode,
    matrix_symbols: &[Vec<u16>],
) -> Result<Vec<Vec<u16>>, ReconstructionError> {
    let Some(first) = matrix_symbols.first() else {
        return Err(ReconstructionError::InvalidChannelCount { count: 0 });
    };
    if first.is_empty()
        || matrix_symbols
            .iter()
            .any(|channel| channel.len() != first.len())
    {
        return Err(ReconstructionError::DimensionMismatch {
            context: "full differential data",
        });
    }
    let steps = mode.steps();
    let offset = steps / 2;
    let mut output = Vec::with_capacity(matrix_symbols.len());
    for symbols in matrix_symbols {
        validate_symbols(symbols, steps)?;
        let mut channel = Vec::with_capacity(symbols.len());
        for (band, symbol) in symbols.iter().copied().enumerate() {
            let previous = if band == 0 { offset } else { channel[band - 1] };
            channel.push((previous + symbol) % steps);
        }
        output.push(channel);
    }
    Ok(output)
}

/// Applies clause 6.6.4 pseudocode 5 for one quantized coefficient.
///
/// # Errors
///
/// Returns [`ReconstructionError`] if `quantized` is outside the selected mode.
pub fn dequantize(quantized: u16, mode: QuantMode) -> Result<f64, ReconstructionError> {
    let steps = mode.steps();
    if quantized >= steps {
        return Err(ReconstructionError::QuantizedValueOutOfRange {
            value: quantized,
            steps,
        });
    }
    Ok((f64::from(quantized) - f64::from(steps) / 2.0) * 820.0
        / (4096.0 * (1.0 + f64::from(mode.index()))))
}

/// Maps one QMF subband through the exact grouped ranges of table 54.
///
/// # Errors
///
/// Returns [`ReconstructionError`] for subband indices above 63.
pub fn qmf_subband_to_parameter_band(
    count: JocBandCount,
    subband: u8,
) -> Result<u8, ReconstructionError> {
    if subband >= 64 {
        return Err(ReconstructionError::InvalidSubband { subband });
    }
    let widths: &[u8] = match count {
        JocBandCount::One => &[64],
        JocBandCount::Three => &[3, 11, 50],
        JocBandCount::Five => &[1, 2, 6, 14, 41],
        JocBandCount::Seven => &[1, 1, 2, 4, 6, 9, 41],
        JocBandCount::Nine => &[1, 1, 1, 2, 2, 2, 5, 9, 41],
        JocBandCount::Twelve => &[1, 1, 1, 1, 2, 2, 3, 3, 4, 5, 12, 29],
        JocBandCount::Fifteen => &[1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 3, 4, 5, 12, 29],
        JocBandCount::TwentyThree => &[
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 4, 5, 6, 7, 16,
        ],
    };
    let mut boundary = 0_u8;
    for (band, width) in widths.iter().copied().enumerate() {
        boundary += width;
        if subband < boundary {
            return Ok(u8::try_from(band).unwrap_or(u8::MAX));
        }
    }
    Err(ReconstructionError::InvalidSubband { subband })
}

/// Applies clause 6.6.5 and returns both this frame's matrix and next state.
///
/// # Errors
///
/// Returns [`ReconstructionError`] for invalid point, channel, band, offset, or
/// previous-state dimensions.
pub fn interpolate_matrix(
    points: &[Vec<Vec<f64>>],
    previous: &[[f64; QMF_SUBBANDS]],
    slope: Slope,
    offsets: &[Option<u8>],
    band_count: JocBandCount,
    timeslots: usize,
) -> Result<InterpolatedMatrix, ReconstructionError> {
    interpolate_matrix_with_timing(
        points,
        previous,
        slope,
        offsets,
        band_count,
        timeslots,
        MatrixTiming::Conformance,
    )
}

#[allow(clippy::too_many_lines)]
pub(crate) fn interpolate_matrix_with_timing(
    points: &[Vec<Vec<f64>>],
    previous: &[[f64; QMF_SUBBANDS]],
    slope: Slope,
    offsets: &[Option<u8>],
    band_count: JocBandCount,
    timeslots: usize,
    timing: MatrixTiming,
) -> Result<InterpolatedMatrix, ReconstructionError> {
    if !matches!(points.len(), 1 | 2) {
        return Err(ReconstructionError::InvalidDataPointCount {
            count: points.len(),
        });
    }
    if timeslots == 0 {
        return Err(ReconstructionError::InvalidTimeslotCount { count: timeslots });
    }
    let timeslot_denominator = f64::from(
        u32::try_from(timeslots)
            .map_err(|_| ReconstructionError::InvalidTimeslotCount { count: timeslots })?,
    );
    if offsets.len() != points.len() || points.iter().any(|point| point.len() != previous.len()) {
        return Err(ReconstructionError::DimensionMismatch {
            context: "interpolation points",
        });
    }
    let bands = usize::from(band_count.value());
    if points
        .iter()
        .flat_map(|point| point.iter())
        .any(|channel| channel.len() != bands)
    {
        return Err(ReconstructionError::DimensionMismatch {
            context: "interpolation parameter bands",
        });
    }
    if slope == Slope::Steep && offsets.iter().any(Option::is_none) {
        return Err(ReconstructionError::DimensionMismatch {
            context: "steep interpolation offsets",
        });
    }

    let channels = previous.len();
    let mut parameter_bands = [0; QMF_SUBBANDS];
    for (subband, band) in parameter_bands.iter_mut().enumerate() {
        *band = usize::from(qmf_subband_to_parameter_band(
            band_count,
            u8::try_from(subband).unwrap_or(u8::MAX),
        )?);
    }
    let expand = |bands: &[f64]| -> [f64; QMF_SUBBANDS] {
        std::array::from_fn(|subband| bands[parameter_bands[subband]])
    };
    let count = |value: usize| {
        u32::try_from(value)
            .map(f64::from)
            .map_err(|_| ReconstructionError::InvalidTimeslotCount { count: timeslots })
    };
    let midpoint = timeslots / 2;
    let mut matrix = vec![vec![[0.0; QMF_SUBBANDS]; channels]; timeslots];
    let mut carry_forward_coefficients = vec![[0.0; QMF_SUBBANDS]; channels];
    for (channel, previous) in previous.iter().enumerate() {
        let first = expand(&points[0][channel]);
        let second = points.get(1).map(|point| expand(&point[channel]));
        carry_forward_coefficients[channel] = second.unwrap_or(first);
        for (timeslot, slot) in matrix.iter_mut().enumerate() {
            let output = &mut slot[channel];
            if let MatrixTiming::SinglePrecision { previous_available } = timing {
                single_precision_slot(
                    output,
                    timeslot,
                    previous_available.then_some(previous),
                    &first,
                    second.as_ref(),
                    slope,
                    offsets,
                );
                continue;
            }
            match (slope, &second) {
                (Slope::Smooth, None) => {
                    ramp(output, previous, &first, count(timeslot + 1)?, timeslot_denominator);
                }
                (Slope::Smooth, Some(_)) if timeslot < midpoint => {
                    ramp(output, previous, &first, count(timeslot + 1)?, count(midpoint)?);
                }
                (Slope::Smooth, Some(second)) => {
                    let position = count(timeslot - midpoint + 1)?;
                    ramp(output, &first, second, position, count(timeslots - midpoint)?);
                }
                (Slope::Steep, second) => {
                    let reached =
                        |index: usize| timeslot >= usize::from(offsets[index].unwrap_or(u8::MAX));
                    *output = match second {
                        _ if !reached(0) => *previous,
                        Some(second) if reached(1) => *second,
                        _ => first,
                    };
                }
            }
        }
    }
    Ok(InterpolatedMatrix {
        matrix,
        next_previous: carry_forward_coefficients,
    })
}

/// `from + position * (to - from) / length`
fn ramp(
    output: &mut [f64; QMF_SUBBANDS],
    from: &[f64; QMF_SUBBANDS],
    to: &[f64; QMF_SUBBANDS],
    position: f64,
    length: f64,
) {
    for ((output, &from), &to) in output.iter_mut().zip(from).zip(to) {
        *output = from + position * (to - from) / length;
    }
}

fn single_precision_slot(
    output: &mut [f64; QMF_SUBBANDS],
    timeslot: usize,
    previous: Option<&[f64; QMF_SUBBANDS]>,
    first: &[f64; QMF_SUBBANDS],
    second: Option<&[f64; QMF_SUBBANDS]>,
    slope: Slope,
    offsets: &[Option<u8>],
) {
    match slope {
        Slope::Steep => {
            // Parsed steep offsets are one-based.
            *output = if timeslot + 1 < usize::from(offsets[0].unwrap_or(u8::MAX)) {
                *previous.unwrap_or(first)
            } else if let Some(second) = second
                && timeslot + 1 >= usize::from(offsets[1].unwrap_or(u8::MAX))
            {
                *second
            } else {
                *first
            };
        }
        Slope::Smooth => {
            let midpoint = MATRIX_TIMESLOTS / 2;
            let (from, to, position, span) = match (second, timeslot.cmp(&midpoint)) {
                (None, _) => (previous, first, timeslot + 1, MATRIX_TIMESLOTS),
                (Some(_), Ordering::Less) => (previous, first, timeslot + 1, midpoint),
                (Some(_), Ordering::Equal) => (None, first, 0, midpoint),
                (Some(second), Ordering::Greater) => {
                    (Some(first), second, timeslot - midpoint, midpoint)
                }
            };
            let Some(from) = from else {
                *output = *to;
                return;
            };
            let alpha = position as f32 * (1.0 / span as f32);
            for ((output, &from), &to) in output.iter_mut().zip(from).zip(to) {
                *output = f64::from(alpha * to as f32 + (1.0 - alpha) * from as f32);
            }
        }
    }
}

/// Reconstructs basis-row QMF values by clause 6.6.6 complex matrix multiplication.
///
/// Inputs use `[channel][timeslot][subband]`; matrices use
/// `[basis_row][channel][timeslot][subband]`, and outputs use
/// `[basis_row][timeslot][subband]`. Rows retain matrix order; this stage does
/// not assign authored-object identities or synthesize PCM.
///
/// # Errors
///
/// Returns [`ReconstructionError`] for any mismatched channel/timeslot shape.
pub fn reconstruct_basis_qmf(
    inputs: &[Vec<[Complex64; QMF_SUBBANDS]>],
    matrices: &[Vec<Vec<[f64; QMF_SUBBANDS]>>],
) -> Result<Vec<Vec<[Complex64; QMF_SUBBANDS]>>, ReconstructionError> {
    let Some(first_input) = inputs.first() else {
        return Err(ReconstructionError::InvalidChannelCount { count: 0 });
    };
    let timeslots = first_input.len();
    if inputs.iter().any(|channel| channel.len() != timeslots)
        || matrices.iter().any(|object| {
            object.len() != inputs.len() || object.iter().any(|channel| channel.len() != timeslots)
        })
    {
        return Err(ReconstructionError::DimensionMismatch {
            context: "object reconstruction",
        });
    }
    let mut outputs = vec![vec![[Complex64::ZERO; QMF_SUBBANDS]; timeslots]; matrices.len()];
    for (object_index, object) in matrices.iter().enumerate() {
        for (channel_index, channel_matrix) in object.iter().enumerate() {
            for (timeslot, coefficients) in channel_matrix.iter().enumerate() {
                let output = &mut outputs[object_index][timeslot];
                let input = &inputs[channel_index][timeslot];
                for ((output, input), &coefficient) in output.iter_mut().zip(input).zip(coefficients)
                {
                    *output += input * coefficient;
                }
            }
        }
    }
    Ok(outputs)
}

/// [`reconstruct_basis_qmf`] for matrices in decoding order, `[row][timeslot][channel][subband]`.
pub(crate) fn reconstruct_rows(
    inputs: &[Vec<[Complex64; QMF_SUBBANDS]>],
    matrices: &[&[Vec<[f64; QMF_SUBBANDS]>]],
) -> Result<Vec<Vec<[Complex64; QMF_SUBBANDS]>>, ReconstructionError> {
    let Some(first_input) = inputs.first() else {
        return Err(ReconstructionError::InvalidChannelCount { count: 0 });
    };
    let timeslots = first_input.len();
    if inputs.iter().any(|channel| channel.len() != timeslots)
        || matrices.iter().any(|row| {
            row.len() != timeslots || row.iter().any(|slot| slot.len() != inputs.len())
        })
    {
        return Err(ReconstructionError::DimensionMismatch {
            context: "object reconstruction",
        });
    }
    Ok(matrices
        .iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(timeslot, slot)| {
                    let mut output = [Complex64::ZERO; QMF_SUBBANDS];
                    for (input, coefficients) in inputs.iter().zip(slot) {
                        let input = &input[timeslot];
                        for band in 0..QMF_SUBBANDS {
                            output[band].re += input[band].re * coefficients[band];
                            output[band].im += input[band].im * coefficients[band];
                        }
                    }
                    output
                })
                .collect()
        })
        .collect())
}

/// The matrix of one row over a frame: per timeslot a blend of two points.
pub(crate) struct RowMatrix {
    /// Coefficients `[channel]` of the last frame's end and of this frame's points.
    points: [Vec<[f32; QMF_SUBBANDS]>; 3],
    /// Per point and channel, whether any coefficient is not zero.
    used: [Vec<bool>; 3],
    /// Per timeslot the two points and the weight of the second.
    slots: Vec<(usize, usize, f32)>,
}

impl RowMatrix {
    fn new(points: [Vec<[f32; QMF_SUBBANDS]>; 3], slots: Vec<(usize, usize, f32)>) -> Self {
        let used = std::array::from_fn(|i| {
            points[i].iter().map(|c: &[f32; QMF_SUBBANDS]| c.iter().any(|&v| v != 0.0)).collect()
        });
        Self { points, used, slots }
    }

    /// A row that keeps its previous coefficients.
    pub(crate) fn held(previous: &[[f64; QMF_SUBBANDS]], timeslots: usize) -> Self {
        let single = previous.iter().map(|c| c.map(|v| v as f32)).collect();
        Self::new([single, Vec::new(), Vec::new()], vec![(0, 0, 0.0); timeslots])
    }

    /// The row's subbands in one timeslot: `sum of inputs[channel] * coefficients`.
    pub(crate) fn mix(&self, inputs: &[Vec<Bands>], timeslot: usize, gain: f32) -> Bands {
        let (from, to, weight) = self.slots[timeslot];
        let mut sum = Bands::ZERO;
        for (channel, input) in inputs.iter().enumerate() {
            let input = &input[timeslot];
            if from == to || weight == 0.0 {
                if self.used[from][channel] {
                    accumulate(&mut sum, input, &self.points[from][channel]);
                }
            } else if self.used[from][channel] || self.used[to][channel] {
                let (from, to) = (&self.points[from][channel], &self.points[to][channel]);
                let mut blend = [0.0; QMF_SUBBANDS];
                for band in 0..QMF_SUBBANDS {
                    blend[band] = weight * to[band] + (1.0 - weight) * from[band];
                }
                accumulate(&mut sum, input, &blend);
            }
        }
        if gain != 1.0 {
            sum.re.iter_mut().chain(&mut sum.im).for_each(|v| *v *= gain);
        }
        sum
    }
}

#[inline]
fn accumulate(sum: &mut Bands, input: &Bands, coefficients: &[f32; QMF_SUBBANDS]) {
    for band in 0..QMF_SUBBANDS {
        sum.re[band] += input.re[band] * coefficients[band];
        sum.im[band] += input.im[band] * coefficients[band];
    }
}

/// [`interpolate_matrix_with_timing`] without writing out every timeslot, for
/// parsed frames of the same shape as the one before. Also returns the
/// coefficients carried into the next frame.
pub(crate) fn row_matrix(
    points: &[Vec<Vec<f64>>],
    previous: &[[f64; QMF_SUBBANDS]],
    slope: Slope,
    offsets: &[Option<u8>],
    band_count: JocBandCount,
    timeslots: usize,
    timing: MatrixTiming,
) -> Result<(RowMatrix, Vec<[f64; QMF_SUBBANDS]>), ReconstructionError> {
    let bands = usize::from(band_count.value());
    if !matches!(points.len(), 1 | 2)
        || timeslots == 0
        || offsets.len() != points.len()
        || points.iter().any(|point| {
            point.len() != previous.len() || point.iter().any(|channel| channel.len() != bands)
        })
        || slope == Slope::Steep && offsets.iter().any(Option::is_none)
    {
        // Its checks name what is wrong.
        interpolate_matrix_with_timing(
            points, previous, slope, offsets, band_count, timeslots, timing,
        )?;
        return Err(ReconstructionError::DimensionMismatch { context: "interpolation points" });
    }
    let mut parameter_bands = [0; QMF_SUBBANDS];
    for (subband, band) in parameter_bands.iter_mut().enumerate() {
        *band = usize::from(qmf_subband_to_parameter_band(band_count, subband as u8)?);
    }
    let expand = |point: &Vec<Vec<f64>>| -> Vec<[f64; QMF_SUBBANDS]> {
        point.iter().map(|c| std::array::from_fn(|subband| c[parameter_bands[subband]])).collect()
    };
    let expanded: Vec<_> = points.iter().map(expand).collect();
    let two = points.len() == 2;
    let offset = |index: usize| usize::from(offsets[index].unwrap_or(u8::MAX));
    let midpoint = timeslots / 2;
    let slots = (0..timeslots)
        .map(|slot| match (slope, timing) {
            (Slope::Steep, _) => {
                // Offsets are one-based in the single-precision timing.
                let (at, available) = match timing {
                    MatrixTiming::Conformance => (slot, true),
                    MatrixTiming::SinglePrecision { previous_available } => {
                        (slot + 1, previous_available)
                    }
                };
                let point = match () {
                    () if at < offset(0) => usize::from(!available),
                    () if two && at >= offset(1) => 2,
                    () => 1,
                };
                (point, point, 0.0)
            }
            (Slope::Smooth, MatrixTiming::Conformance) => {
                let (from, to, position, span) = match () {
                    () if !two => (0, 1, slot + 1, timeslots),
                    () if slot < midpoint => (0, 1, slot + 1, midpoint),
                    () => (1, 2, slot - midpoint + 1, timeslots - midpoint),
                };
                (from, to, (position as f64 / span as f64) as f32)
            }
            (Slope::Smooth, MatrixTiming::SinglePrecision { previous_available }) => {
                let midpoint = MATRIX_TIMESLOTS / 2;
                let (from, to, position, span) = match () {
                    () if !two => (0, 1, slot + 1, MATRIX_TIMESLOTS),
                    () if slot < midpoint => (0, 1, slot + 1, midpoint),
                    () => (1, 2, slot - midpoint, midpoint),
                };
                if from == 0 && !previous_available || position == 0 {
                    (1, 1, 0.0)
                } else {
                    (from, to, position as f32 * (1.0 / span as f32))
                }
            }
        })
        .collect();
    let single = |point: &[[f64; QMF_SUBBANDS]]| -> Vec<[f32; QMF_SUBBANDS]> {
        point.iter().map(|c| c.map(|v| v as f32)).collect()
    };
    let points = [
        single(previous),
        single(&expanded[0]),
        expanded.get(1).map_or_else(Vec::new, |point| single(point)),
    ];
    let carried = expanded.into_iter().next_back().unwrap_or_default();
    Ok((RowMatrix::new(points, slots), carried))
}

fn validate_symbols(symbols: &[u16], steps: u16) -> Result<(), ReconstructionError> {
    for &value in symbols {
        if value >= steps {
            return Err(ReconstructionError::QuantizedValueOutOfRange { value, steps });
        }
    }
    Ok(())
}

#[cfg(test)]
mod row_matrix_tests {
    use super::*;

    /// Every slope, point count and timing against the written-out matrices.
    #[test]
    fn mixes_as_the_interpolated_matrix_does() {
        let value = |seed: usize| ((seed * 37) % 101) as f64 / 50.0 - 1.0;
        let previous: Vec<[f64; 64]> =
            (0..5).map(|c| std::array::from_fn(|b| if c == 2 { 0.0 } else { value(c * 64 + b) })).collect();
        let inputs: Vec<Vec<Bands>> = (0..5)
            .map(|c| {
                (0..24)
                    .map(|t| Bands {
                        re: std::array::from_fn(|b| value(c * 7 + t * 11 + b) as f32),
                        im: std::array::from_fn(|b| value(c * 5 + t * 13 + b * 3) as f32),
                    })
                    .collect()
            })
            .collect();
        for count in 1..=2 {
            for slope in [Slope::Smooth, Slope::Steep] {
                for timing in [
                    MatrixTiming::Conformance,
                    MatrixTiming::SinglePrecision { previous_available: true },
                    MatrixTiming::SinglePrecision { previous_available: false },
                ] {
                    let points: Vec<Vec<Vec<f64>>> = (0..count)
                        .map(|p| (0..5).map(|c| (0..9).map(|b| value(p * 100 + c * 9 + b)).collect()).collect())
                        .collect();
                    let offsets = [Some(6), Some(17)];
                    let args = (&points[..], &previous[..], &offsets[..count], JocBandCount::Nine);
                    let full = interpolate_matrix_with_timing(args.0, args.1, slope, args.2, args.3, 24, timing).unwrap();
                    let (row, carried) = row_matrix(args.0, args.1, slope, args.2, args.3, 24, timing).unwrap();
                    assert_eq!(carried, full.next_previous);
                    for t in 0..24 {
                        let got = row.mix(&inputs, t, 0.5);
                        for b in 0..64 {
                            let want: f64 = (0..5).map(|c| f64::from(inputs[c][t].re[b]) * full.matrix[t][c][b]).sum();
                            assert!((f64::from(got.re[b]) - 0.5 * want).abs() < 2e-6, "{count} {slope:?} {timing:?} {t}");
                            let want: f64 = (0..5).map(|c| f64::from(inputs[c][t].im[b]) * full.matrix[t][c][b]).sum();
                            assert!((f64::from(got.im[b]) - 0.5 * want).abs() < 2e-6);
                        }
                    }
                }
            }
        }
    }
}
