// pattern: Functional Core

//! Normative Enhanced AC-3 mantissa expansion and traversal.
//!
//! The tables and equations in this module are from ETSI TS 102 366 V1.4.1,
//! clauses 6.3.2 through 6.3.5 and Tables 6.17 through 6.23. Dither samples
//! are supplied by the caller so this module remains deterministic and does
//! not choose a non-normative random-number generator.

use openjoc_bitio::BitRead;

use crate::Eac3Error;

/// Table 6.17/6.18 quantizer properties for one bap value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MantissaQuantizer {
    /// Number of quantization levels. A zero value denotes bap 0.
    pub levels: u32,
    /// Number of bits occupied by a single word or packed group.
    pub group_bits: u8,
    /// Number of quantized words represented by one packed group.
    pub group_size: u8,
    /// Whether the code indexes Tables 6.19 through 6.23.
    pub symmetric: bool,
}

/// Opt-in trace for one conventional mantissa element.
///
/// The production decoder does not allocate this representation. It is used
/// only by the diagnostic exact-AU history harness to prove raw codeword,
/// grouping, dither, and dequantization provenance without a second cursor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MantissaDecodeTrace {
    pub raw_codes: Vec<u16>,
    pub grouped: Vec<bool>,
    pub group_positions: Vec<u8>,
    pub dither_values: Vec<f64>,
    pub dequantized: Vec<f64>,
}

/// Tables 6.17 and 6.18 by bap.
const QUANTIZERS: [MantissaQuantizer; 16] = {
    const fn row(levels: u32, group_bits: u8, group_size: u8, symmetric: bool) -> MantissaQuantizer {
        MantissaQuantizer { levels, group_bits, group_size, symmetric }
    }
    [
        row(0, 0, 1, false),
        row(3, 5, 3, true),
        row(5, 7, 3, true),
        row(7, 3, 1, true),
        row(11, 7, 2, true),
        row(15, 4, 1, true),
        row(32, 5, 1, false),
        row(64, 6, 1, false),
        row(128, 7, 1, false),
        row(256, 8, 1, false),
        row(512, 9, 1, false),
        row(1_024, 10, 1, false),
        row(2_048, 11, 1, false),
        row(4_096, 12, 1, false),
        row(16_384, 14, 1, false),
        row(65_536, 16, 1, false),
    ]
};

/// Returns the Table 6.17/6.18 quantizer description for `bap`.
///
/// # Errors
///
/// Returns [`Eac3Error::InvalidMantissaBap`] for values outside 0 through 15.
pub fn mantissa_quantizer(bap: u8) -> Result<MantissaQuantizer, Eac3Error> {
    match QUANTIZERS.get(usize::from(bap)) {
        Some(quantizer) => Ok(*quantizer),
        None => Err(Eac3Error::InvalidMantissaBap { actual: bap }),
    }
}

/// Decodes one Table 6.19–6.23 code or one asymmetric two's-complement word.
///
/// The returned value is the fractional mantissa before the exponent right
/// shift described by clause 6.3.2 or 6.3.3.
///
/// # Errors
///
/// Returns a structured error for an invalid bap or code.
pub fn decode_mantissa_code(bap: u8, code: u16) -> Result<f64, Eac3Error> {
    let quantizer = mantissa_quantizer(bap)?;
    if u32::from(code) >= quantizer.levels {
        return Err(Eac3Error::InvalidMantissaCode { bap, actual: code });
    }
    if bap == 0 {
        return Ok(0.0);
    }
    if quantizer.symmetric {
        return Ok(SYMMETRIC[usize::from(bap)][usize::from(code)]);
    }

    let sign_bit = 1_i32 << (quantizer.group_bits - 1);
    let raw = i32::from(code);
    let signed = if raw & sign_bit != 0 {
        raw - (1_i32 << quantizer.group_bits)
    } else {
        raw
    };
    let denominator = 1_i32 << (quantizer.group_bits - 1);
    Ok(f64::from(signed) / f64::from(denominator))
}

/// Tables 6.19 to 6.23, `[bap][code]`: `2 (code - midpoint) / levels`.
const SYMMETRIC: [[f64; 16]; 6] = {
    let mut values = [[0.0; 16]; 6];
    let mut bap = 1;
    while bap < 6 {
        let levels = QUANTIZERS[bap].levels as i32;
        let mut code = 0;
        while code < levels {
            values[bap][code as usize] = (2 * (code - (levels - 1) / 2)) as f64 / levels as f64;
            code += 1;
        }
        bap += 1;
    }
    values
};

/// `2^-63`: a left-aligned 64-bit word as a fraction.
const SHIFT_WORD: f64 = 1.0 / 9_223_372_036_854_775_808.0;

/// `2^-exponent`
const SHIFTS: [f64; 25] = {
    let mut shifts = [1.0; 25];
    let mut exponent = 1;
    while exponent < 25 {
        shifts[exponent] = shifts[exponent - 1] / 2.0;
        exponent += 1;
    }
    shifts
};

/// Applies the clause 6.3.2/6.3.3 exponent right shift to a fractional value.
///
/// # Errors
///
/// Returns [`Eac3Error::ExponentOutOfRange`] unless `exponent` is in 0 through
/// 24, the range specified for an AC-3 exponent.
pub fn shift_mantissa(value: f64, exponent: u8) -> Result<f64, Eac3Error> {
    if exponent > 24 {
        return Err(Eac3Error::ExponentOutOfRange {
            actual: i16::from(exponent),
        });
    }
    Ok(value * SHIFTS[usize::from(exponent)])
}

/// Expands one packed mantissa group in frequency order.
///
/// The equations are the decoder equations printed in clause 6.3.5. A
/// partial group at the end of an exponent set is handled by the traversal
/// function; this function always returns the complete packed group.
///
/// # Errors
///
/// Returns [`Eac3Error::InvalidMantissaGroupCode`] for a group code outside
/// the product of the quantizer levels, or [`Eac3Error::InvalidMantissaBap`]
/// for a non-grouped bap.
pub fn ungroup_mantissa_code(bap: u8, group_code: u16) -> Result<Vec<u16>, Eac3Error> {
    let size = usize::from(mantissa_quantizer(bap)?.group_size);
    Ok(ungroup(bap, group_code)?[..size].to_vec())
}

/// The values of one group; a pair leaves the last at zero.
fn ungroup(bap: u8, group_code: u16) -> Result<[u16; 3], Eac3Error> {
    let values = match bap {
        1 => {
            if group_code >= 27 {
                return Err(Eac3Error::InvalidMantissaGroupCode {
                    bap,
                    actual: group_code,
                });
            }
            [group_code / 9, (group_code % 9) / 3, group_code % 3]
        }
        2 => {
            if group_code >= 125 {
                return Err(Eac3Error::InvalidMantissaGroupCode {
                    bap,
                    actual: group_code,
                });
            }
            [group_code / 25, (group_code % 25) / 5, group_code % 5]
        }
        4 => {
            if group_code >= 121 {
                return Err(Eac3Error::InvalidMantissaGroupCode {
                    bap,
                    actual: group_code,
                });
            }
            [group_code / 11, group_code % 11, 0]
        }
        _ => {
            return Err(Eac3Error::InvalidMantissaBap { actual: bap });
        }
    };
    Ok(values)
}

/// Carries grouped mantissa state across exponent sets in one audio block.
///
/// TS 102 366 clause 6.3.5 says that a partial bap 1/2/4 group is shared with
/// the next exponent set. The state is reset by the audio-block caller, not by
/// each channel or exponent-set slice.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct MantissaGroupingState {
    values: [[u16; 3]; 16],
    raw_codes: [u16; 16],
    positions: [u8; 16],
}

/// One quantized mantissa value and the packed word that supplied it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MantissaCode {
    pub(crate) value: u16,
    pub(crate) raw_code: u16,
    pub(crate) grouped: bool,
    pub(crate) group_position: u8,
}

impl MantissaGroupingState {
    /// Reads or reuses one mantissa code in clause 6.3.5 frequency order.
    ///
    /// Grouped codewords are tracked independently for bap 1, 2, and 4, so a
    /// different bap may occur between values in the same pending group.
    #[inline]
    pub(crate) fn next_code<R: BitRead>(
        &mut self,
        bits: &mut R,
        bap: u8,
    ) -> Result<MantissaCode, Eac3Error> {
        let quantizer = mantissa_quantizer(bap)?;
        if bap == 0 {
            return Ok(MantissaCode {
                value: 0,
                raw_code: 0,
                grouped: false,
                group_position: 0,
            });
        }
        if quantizer.group_size == 1 {
            let raw_code = u16::try_from(bits.read_bits(quantizer.group_bits)?)
                .map_err(|_| Eac3Error::FrameSizeOverflow)?;
            if u32::from(raw_code) >= quantizer.levels {
                return Err(Eac3Error::InvalidMantissaCode {
                    bap,
                    actual: raw_code,
                });
            }
            return Ok(MantissaCode {
                value: raw_code,
                raw_code,
                grouped: false,
                group_position: 0,
            });
        }

        let index = usize::from(bap);
        let group_position = self.positions[index];
        let raw_code = if group_position == 0 {
            let raw_code = u16::try_from(bits.read_bits(quantizer.group_bits)?)
                .map_err(|_| Eac3Error::FrameSizeOverflow)?;
            // Refuses codes past the last group.
            self.values[index] = ungroup(bap, raw_code)?;
            self.raw_codes[index] = raw_code;
            raw_code
        } else {
            // The pending packed word is reused without consuming bits.
            self.raw_codes[index]
        };
        let value = self.values[index][usize::from(group_position)];
        let next_position = group_position + 1;
        self.positions[index] = if next_position == quantizer.group_size {
            0
        } else {
            next_position
        };
        Ok(MantissaCode {
            value,
            raw_code,
            grouped: true,
            group_position,
        })
    }

    /// Advances a copy of this state without reading bits, returning the bit
    /// width and group position for one frequency-ordered mantissa.
    pub(crate) fn next_width(&mut self, bap: u8) -> Result<(u8, u8), Eac3Error> {
        let quantizer = mantissa_quantizer(bap)?;
        if bap == 0 {
            return Ok((0, 0));
        }
        if quantizer.group_size == 1 {
            return Ok((quantizer.group_bits, 0));
        }
        let index = usize::from(bap);
        let group_position = self.positions[index];
        let width = if group_position == 0 {
            quantizer.group_bits
        } else {
            0
        };
        let next_position = group_position + 1;
        self.positions[index] = if next_position == quantizer.group_size {
            0
        } else {
            next_position
        };
        Ok((width, group_position))
    }
}

/// Moves `bits` past the words of `baps` as long as they need no check: every
/// code of an ungrouped two's-complement word is valid. Returns how many of the
/// baps were passed.
pub(crate) fn skip_unchecked<R: BitRead>(bits: &mut R, baps: &[u8]) -> Result<usize, Eac3Error> {
    let mut width = 0_usize;
    let mut passed = 0;
    for &bap in baps {
        if (1..=5).contains(&bap) || bap > 15 {
            break;
        }
        width += usize::from(QUANTIZERS[usize::from(bap)].group_bits);
        passed += 1;
    }
    while width > 0 {
        let step = width.min(56);
        bits.read_bits(step as u8)?;
        width -= step;
    }
    Ok(passed)
}

/// Traverses a channel's mantissa words in frequency order.
///
/// `baps`, `exponents`, and `dither_flags` are parallel arrays. For a dithered
/// bap-zero bin, the next value in `dither_values` is used; the caller owns the
/// random sequence and may choose any sequence allowed by clause 6.3.4.
/// Grouped words are shared across interleaved bap values and exponent-set
/// calls. A final partial group consumes its packed code and ignores dummy
/// values, as required by clause 6.3.5.
///
/// # Errors
///
/// Returns a structured error for malformed dimensions, invalid exponents or
/// baps, missing dither samples, invalid packed codes, or bitstream truncation.
pub fn decode_mantissas<R: BitRead>(
    bits: &mut R,
    baps: &[u8],
    exponents: &[u8],
    dither_flags: &[bool],
    dither_values: &[f64],
) -> Result<Vec<f64>, Eac3Error> {
    let mut grouping = MantissaGroupingState::default();
    decode_mantissas_with_state(
        bits,
        baps,
        exponents,
        dither_flags,
        dither_values,
        &mut grouping,
    )
}

/// Decodes one exponent-set slice while retaining grouped state supplied by
/// the audio-block caller.
pub(crate) fn decode_mantissas_with_state<R: BitRead>(
    bits: &mut R,
    baps: &[u8],
    exponents: &[u8],
    dither_flags: &[bool],
    dither_values: &[f64],
    grouping: &mut MantissaGroupingState,
) -> Result<Vec<f64>, Eac3Error> {
    decode_mantissas_with_state_and_trace(
        bits,
        baps,
        exponents,
        dither_flags,
        dither_values,
        grouping,
        None,
    )
}

pub(crate) fn decode_mantissas_with_state_and_trace<R: BitRead>(
    bits: &mut R,
    baps: &[u8],
    exponents: &[u8],
    dither_flags: &[bool],
    dither_values: &[f64],
    grouping: &mut MantissaGroupingState,
    mut trace: Option<&mut MantissaDecodeTrace>,
) -> Result<Vec<f64>, Eac3Error> {
    if baps.len() != exponents.len() {
        return Err(Eac3Error::MantissaExponentLengthMismatch {
            baps: baps.len(),
            exponents: exponents.len(),
        });
    }
    if baps.len() != dither_flags.len() {
        return Err(Eac3Error::MantissaDitherLengthMismatch {
            expected: baps.len(),
            actual: dither_flags.len(),
        });
    }
    if let Some(&actual) = baps.iter().find(|&&bap| bap > 15) {
        return Err(Eac3Error::InvalidMantissaBap { actual });
    }
    for &exponent in exponents {
        if exponent > 24 {
            return Err(Eac3Error::ExponentOutOfRange {
                actual: i16::from(exponent),
            });
        }
    }

    let mut values = Vec::with_capacity(baps.len());
    let mut dither_index = 0;
    if trace.is_none() {
        for (index, (&bap, &exponent)) in baps.iter().zip(exponents).enumerate() {
            let shift = SHIFTS[usize::from(exponent)];
            let quantizer = QUANTIZERS[usize::from(bap)];
            values.push(match bap {
                0 if !dither_flags[index] => 0.0,
                0 => {
                    let value = dither_values.get(dither_index);
                    dither_index += 1;
                    value.ok_or_else(|| Eac3Error::MissingDitherValue { index })? * shift
                }
                // Two's complement; every code is valid.
                6..=15 => {
                    let unused = 64 - u32::from(quantizer.group_bits);
                    let code = bits.read_bits(quantizer.group_bits)?;
                    // The scale is a power of two, so this is exact.
                    ((code << unused) as i64 as f64) * (SHIFT_WORD * shift)
                }
                _ => {
                    let code = grouping.next_code(bits, bap)?;
                    decode_mantissa_code(bap, code.value)? * shift
                }
            });
        }
        return Ok(values);
    }
    let mut index = 0;
    while index < baps.len() {
        let bap = baps[index];
        if bap == 0 {
            let dither_value = if dither_flags[index] {
                let value = *dither_values
                    .get(dither_index)
                    .ok_or_else(|| Eac3Error::MissingDitherValue { index })?;
                dither_index += 1;
                value
            } else {
                0.0
            };
            let dequantized = shift_mantissa(dither_value, exponents[index])?;
            if let Some(trace) = trace.as_deref_mut() {
                trace.raw_codes.push(0);
                trace.grouped.push(false);
                trace.group_positions.push(0);
                trace.dither_values.push(dither_value);
                trace.dequantized.push(dequantized);
            }
            values.push(dequantized);
            index += 1;
            continue;
        }

        let code = grouping.next_code(bits, bap)?;
        let value = decode_mantissa_code(bap, code.value)?;
        let dequantized = shift_mantissa(value, exponents[index])?;
        if let Some(trace) = trace.as_deref_mut() {
            trace.raw_codes.push(code.raw_code);
            trace.grouped.push(code.grouped);
            trace.group_positions.push(code.group_position);
            trace.dither_values.push(0.0);
            trace.dequantized.push(dequantized);
        }
        values.push(dequantized);
        index += 1;
    }
    Ok(values)
}
