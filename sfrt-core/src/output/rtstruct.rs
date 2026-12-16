//! RTSTRUCT 写回：复用 rtview-core 的通用实现；SFRT 结构集标签默认 "SFRT"。
use rtview_core::{CoreError, DicomData, DicomRoi};
use std::path::Path;

/// 写回一份包含 `rois` 的 RTSTRUCT 文件到 `path`；结构集标签默认 "SFRT"。
pub fn write_rtstruct(data: &DicomData, rois: &[DicomRoi], path: &Path) -> Result<(), CoreError> {
    rtview_core::write_rtstruct(data, rois, path, "SFRT")
}
