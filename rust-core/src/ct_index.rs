//! 独立的 CT 按需读取接口，不替代包含 RT 引用验证的完整 StudySession。
use crate::dicom_parser::{
    ct_content_revision, image_slice_metadata, validate_image_series, ImageSliceMetadata,
};
use crate::image_decode::decode_image_into;
use crate::revision::{read_header, read_object};
use crate::{check_cancel, CoreError};
use dicom::dictionary_std::tags;
use ndarray::Array3;
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};
use walkdir::WalkDir;

/// 已完成全序列身份/几何验证的 CT 索引，不持有像素对象或完整体积。
///
/// 建索引仍流式读取全部文件以生成完整 SHA-256，但不解析/保留 PixelData。
/// 像素有效性在读取该片时验证；本类型不表示已验证 RT 对象或医学准确性。
pub struct CtSeriesIndex {
    slices: Vec<ImageSliceMetadata>,
    content_revision: String,
}

impl CtSeriesIndex {
    pub fn open(folder: impl AsRef<Path>) -> Result<Self, CoreError> {
        Self::open_with_cancel(folder, &AtomicBool::new(false))
    }

    pub fn open_with_cancel(
        folder: impl AsRef<Path>,
        cancel: &AtomicBool,
    ) -> Result<Self, CoreError> {
        check_cancel(cancel)?;
        let mut slices = Vec::new();
        for entry in WalkDir::new(folder) {
            check_cancel(cancel)?;
            let entry = entry.map_err(|_| CoreError::Load("无法遍历 DICOM 目录。".into()))?;
            if !entry.file_type().is_file() {
                continue;
            }
            let (object, revision) = match read_header(entry.path(), cancel) {
                Ok(value) => value,
                Err(CoreError::Cancelled) => return Err(CoreError::Cancelled),
                Err(_) => continue, // 与完整加载一样，允许目录包含非 DICOM 文件。
            };
            let sop = object
                .element(tags::SOP_CLASS_UID)
                .ok()
                .and_then(|element| element.to_str().ok());
            let modality = object
                .element(tags::MODALITY)
                .ok()
                .and_then(|element| element.to_str().ok());
            if sop.as_deref() == Some("1.2.840.10008.5.1.4.1.1.4")
                || modality.as_deref() == Some("MR")
            {
                return Err(CoreError::Load(
                    "按需 CT 索引不支持 MR 或混合影像输入。".into(),
                ));
            }
            if sop.as_deref() == Some("1.2.840.10008.5.1.4.1.1.2") {
                slices.push(image_slice_metadata(entry.path(), &object, revision)?);
            } else if modality.as_deref() == Some("CT") {
                return Err(CoreError::Load("按需 CT 索引仅支持经典单帧 CT。".into()));
            }
        }
        validate_image_series(&mut slices)?;
        check_cancel(cancel)?;
        let content_revision = ct_content_revision(&slices);
        Ok(Self {
            slices,
            content_revision,
        })
    }

    /// (切片数, 行数, 列数)，与返回体积的 ndarray 轴序一致。
    pub fn shape(&self) -> (usize, usize, usize) {
        (self.slices.len(), self.slices[0].rows, self.slices[0].cols)
    }

    /// (dx, dy, dz)，单切片与完整加载一致使用 dz=1。
    pub fn spacing(&self) -> (f64, f64, f64) {
        let first = &self.slices[0];
        let dz = self
            .slices
            .get(1)
            .map_or(1.0, |next| (next.z_pos - first.z_pos).abs());
        (first.spacing_x, first.spacing_y, dz)
    }

    pub fn origin(&self) -> (f64, f64, f64) {
        let first = &self.slices[0];
        (first.x_pos, first.y_pos, first.z_pos)
    }

    pub fn directions(&self) -> ((f64, f64, f64), (f64, f64, f64)) {
        (self.slices[0].row_dir, self.slices[0].col_dir)
    }

    pub fn content_revision(&self) -> &str {
        &self.content_revision
    }

    /// 按已验证的 z 顺序返回一片行优先 i16 像素；只复核本次读取片的完整摘要。
    /// 不缓存像素，来源变化需重新建索引；调用者可逐片消费并自行控制驻留量。
    pub fn decode_slice(&self, index: usize, cancel: &AtomicBool) -> Result<Vec<i16>, CoreError> {
        check_cancel(cancel)?;
        let meta = self
            .slices
            .get(index)
            .ok_or_else(|| CoreError::OutOfRange("CT 切片索引超出范围。".into()))?;
        let len = meta
            .rows
            .checked_mul(meta.cols)
            .ok_or_else(|| CoreError::Load("影像尺寸过大。".into()))?;
        let mut target = vec![0; len];
        self.decode_into(index, &mut target, cancel)?;
        Ok(target)
    }

    /// 显式物化全部 CT；任一片失败或取消均不返回半成品，不组装 RT/DicomData。
    pub fn materialize(&self, cancel: &AtomicBool) -> Result<Arc<Array3<i16>>, CoreError> {
        check_cancel(cancel)?;
        let shape = self.shape();
        let plane = shape
            .1
            .checked_mul(shape.2)
            .ok_or_else(|| CoreError::Load("影像尺寸过大。".into()))?;
        let len = plane
            .checked_mul(shape.0)
            .ok_or_else(|| CoreError::Load("影像体积过大。".into()))?;
        let mut target = vec![0; len];
        for (index, slice) in target.chunks_exact_mut(plane).enumerate() {
            self.decode_into(index, slice, cancel)?;
        }
        check_cancel(cancel)?;
        let volume = Array3::from_shape_vec(shape, target)
            .map_err(|_| CoreError::Load("影像体积尺寸无效。".into()))?;
        Ok(Arc::new(volume))
    }

    fn decode_into(
        &self,
        index: usize,
        target: &mut [i16],
        cancel: &AtomicBool,
    ) -> Result<(), CoreError> {
        let meta = &self.slices[index];
        let (object, _) = read_object(&meta.path, Some(&meta.content_revision), cancel)?;
        decode_image_into(&object, meta.rows, meta.cols, target, cancel)?;
        Ok(())
    }
}
