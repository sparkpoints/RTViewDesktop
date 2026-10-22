use crate::{CoreError, check_cancel};
use dicom::object::{DefaultDicomObject, from_reader};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufReader, Read},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

struct RevisionReader<'a, R> {
    source: R,
    hash: Sha256,
    cancel: &'a AtomicBool,
}

impl<R: Read> Read for RevisionReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("DICOM read cancelled"));
        }
        let limit = buffer.len().min(64 * 1024);
        let count = self.source.read(&mut buffer[..limit])?;
        self.hash.update(&buffer[..count]);
        Ok(count)
    }
}

fn drain(reader: &mut impl Read) -> io::Result<()> {
    let mut buffer = [0; 64 * 1024];
    while reader.read(&mut buffer)? != 0 {}
    Ok(())
}

pub(crate) fn file_revision(path: &Path, cancel: &AtomicBool) -> Result<String, CoreError> {
    let mut reader = source_reader(path, cancel)?;
    let result = drain(&mut reader);
    check_cancel(cancel)?;
    result.map_err(|_| CoreError::Load("读取 DICOM 来源文件失败，请重新加载。".into()))?;
    Ok(format!("sha256:{:x}", reader.hash.finalize()))
}

fn source_reader<'a>(
    path: &Path,
    cancel: &'a AtomicBool,
) -> Result<RevisionReader<'a, BufReader<File>>, CoreError> {
    check_cancel(cancel)?;
    let file = File::open(path)
        .map_err(|_| CoreError::Load("无法读取 DICOM 来源文件，请重新加载。".into()))?;
    Ok(RevisionReader {
        source: BufReader::new(file),
        hash: Sha256::new(),
        cancel,
    })
}

/// 解析器与摘要消费同一文件流；解析失败立即退出，不保留完整原始文件副本。
pub(crate) fn read_object(
    path: &Path,
    expected: Option<&str>,
    cancel: &AtomicBool,
) -> Result<(DefaultDicomObject, String), CoreError> {
    let mut reader = source_reader(path, cancel)?;
    let result = from_reader(&mut reader);
    check_cancel(cancel)?;
    let object = result.map_err(|_| CoreError::Load("无法解析 DICOM 来源文件。".into()))?;
    let result = drain(&mut reader);
    check_cancel(cancel)?;
    result.map_err(|_| CoreError::Load("读取 DICOM 来源文件失败，请重新加载。".into()))?;
    let revision = format!("sha256:{:x}", reader.hash.finalize());
    if expected.is_some_and(|expected| expected != revision) {
        return Err(CoreError::Load("DICOM 对象内容已变化，请重新加载。".into()));
    }
    Ok((object, revision))
}

/// 仅解析 PixelData 前的属性；仍消费完整文件流以保持来源摘要语义。
pub(crate) fn read_header(
    path: &Path,
    cancel: &AtomicBool,
) -> Result<(DefaultDicomObject, String), CoreError> {
    let mut reader = source_reader(path, cancel)?;
    let result = dicom::object::OpenFileOptions::new()
        .read_until(dicom::dictionary_std::tags::PIXEL_DATA)
        .from_reader(&mut reader);
    check_cancel(cancel)?;
    let object = result.map_err(|_| CoreError::Load("无法解析 DICOM 来源文件。".into()))?;
    let result = drain(&mut reader);
    check_cancel(cancel)?;
    result.map_err(|_| CoreError::Load("读取 DICOM 来源文件失败，请重新加载。".into()))?;
    Ok((object, format!("sha256:{:x}", reader.hash.finalize())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_large_stream_is_rejected_before_reading_the_whole_input() {
        let cancel = AtomicBool::new(false);
        let input_bytes = 4_u64 * 1024 * 1024 * 1024;
        let mut reader = RevisionReader {
            source: io::repeat(0).take(input_bytes),
            hash: Sha256::new(),
            cancel: &cancel,
        };
        assert!(from_reader(&mut reader).is_err());
        assert!(input_bytes - reader.source.limit() <= 64 * 1024);
    }
}
