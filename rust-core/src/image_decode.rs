use crate::{check_cancel, CoreError};
use dicom::dictionary_std::tags;
use dicom::object::DefaultDicomObject;
use dicom::pixeldata::{PixelDecoder, PixelRepresentation};
use std::sync::atomic::AtomicBool;

pub(crate) fn decode_image_into(
    obj: &DefaultDicomObject,
    rows: usize,
    cols: usize,
    target: &mut [i16],
    cancel: &AtomicBool,
) -> Result<(i16, i16), CoreError> {
    check_cancel(cancel)?;
    let invalid = || CoreError::Load("影像像素布局、数量或解码结果无效。".into());
    let frames = match obj.element(tags::NUMBER_OF_FRAMES) {
        Ok(element) => element.to_int::<u32>().map_err(|_| invalid())?,
        Err(_) => 1,
    };
    let photometric = obj
        .element(tags::PHOTOMETRIC_INTERPRETATION)
        .ok()
        .and_then(|element| element.to_str().ok());
    if frames != 1
        || obj
            .element(tags::SAMPLES_PER_PIXEL)
            .ok()
            .and_then(|element| element.to_int::<u16>().ok())
            != Some(1)
        || !matches!(
            photometric.as_deref().map(str::trim),
            Some("MONOCHROME1" | "MONOCHROME2")
        )
    {
        return Err(invalid());
    }
    for tag in [tags::RESCALE_SLOPE, tags::RESCALE_INTERCEPT] {
        if let Ok(element) = obj.element(tag) {
            let values = element.to_multi_float64().map_err(|_| invalid())?;
            if values.len() != 1
                || !values[0].is_finite()
                || (tag == tags::RESCALE_SLOPE && values[0] == 0.0)
            {
                return Err(invalid());
            }
        }
    }
    let pixels = obj.decode_pixel_data().map_err(|_| invalid())?;
    check_cancel(cancel)?;
    let count = rows
        .checked_mul(cols)
        .filter(|count| *count > 0)
        .ok_or_else(invalid)?;
    let expected_bytes = count
        .checked_mul(usize::from(pixels.bits_allocated() / 8))
        .ok_or_else(invalid)?;
    let padding = expected_bytes % 2 == 1
        && pixels.data().len() == expected_bytes + 1
        && pixels.data().last() == Some(&0);
    if !matches!(pixels.bits_allocated(), 8 | 16)
        || pixels.bits_stored() == 0
        || pixels.bits_stored() > pixels.bits_allocated()
        || pixels.rows() as usize != rows
        || pixels.columns() as usize != cols
        || pixels.number_of_frames() != 1
        || pixels.samples_per_pixel() != 1
        || (pixels.data().len() != expected_bytes && !padding)
        || target.len() != count
    {
        return Err(invalid());
    }

    // 与 dicom-rs 的默认 Modality LUT 同域：8 位路径使用全部 8 位。
    // 只有整个输入域 rescale 后均在 i16 范围内，才能安全直出 i16；
    // 否则只检查实际像素，不能因未使用的 LUT 项越界而拒绝合法影像。
    let bits = if pixels.bits_allocated() == 8 {
        8
    } else {
        pixels.bits_stored()
    };
    let signed = pixels.pixel_representation() == PixelRepresentation::Signed;
    let (low, high) = if signed {
        let half = (1_u32 << (bits - 1)) as f64;
        (-half, half - 1.0)
    } else {
        (0.0, ((1_u32 << bits) - 1) as f64)
    };
    let rescale = pixels.rescale().map_err(|_| invalid())?;
    let rescale = rescale.first().ok_or_else(invalid)?;
    let in_range =
        |value: f64| value.is_finite() && value >= i16::MIN as f64 && value <= i16::MAX as f64;
    let direct = in_range(rescale.apply(low)) && in_range(rescale.apply(high));
    let mut min = i16::MAX;
    let mut max = i16::MIN;
    if direct {
        let values = pixels.to_vec::<i16>().map_err(|_| invalid())?;
        if values.len() != count {
            return Err(invalid());
        }
        for (source, destination) in values.chunks_exact(cols).zip(target.chunks_exact_mut(cols)) {
            check_cancel(cancel)?;
            destination.copy_from_slice(source);
            for &value in source {
                min = min.min(value);
                max = max.max(value);
            }
        }
    } else {
        // 恰好一次 Modality LUT，并保留截断前的有限值/严格范围检查。
        let values = pixels.to_vec::<f64>().map_err(|_| invalid())?;
        if values.len() != count {
            return Err(invalid());
        }
        for (source, destination) in values.chunks_exact(cols).zip(target.chunks_exact_mut(cols)) {
            check_cancel(cancel)?;
            for (&value, output) in source.iter().zip(destination) {
                if !in_range(value) {
                    return Err(CoreError::Load(
                        "影像 rescale 后的像素超出 i16 存储范围。".into(),
                    ));
                }
                let value = value as i16;
                *output = value;
                min = min.min(value);
                max = max.max(value);
            }
        }
    }
    check_cancel(cancel)?;
    Ok((min, max))
}
