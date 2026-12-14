//! Render trang PDF thành ảnh bằng WinRT `Windows.Data.Pdf` (có sẵn trong Windows 10/11).

use std::cmp::Ordering;
use std::path::Path;

use image::DynamicImage;
use windows::core::{Error, HSTRING, PCWSTR};
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::StrCmpLogicalW;

use super::{render_size, PdfPages};

/// WinRT cần COM trên thread gọi nó. Dùng MTA để chờ thao tác bất đồng bộ (`join`) mà
/// không cần vòng lặp thông điệp. Không gỡ ra khi xong: crate `windows` giữ sẵn các
/// factory WinRT đã tạo, nên MTA phải sống tới khi app tắt.
pub fn init_thread() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// So sánh hai tên file đúng như File Explorer xếp theo tên (số theo giá trị, theo ngôn ngữ).
pub fn compare_names(a: &str, b: &str) -> Ordering {
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (a, b) = (wide(a), wide(b));
    unsafe { StrCmpLogicalW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr())) }.cmp(&0)
}

struct WinPdf {
    doc: PdfDocument,
}

/// Mở file PDF bằng WinRT để render từng trang.
pub fn open_pdf(path: &Path) -> Result<Box<dyn PdfPages>, String> {
    let fail = |e: Error| format!("không mở được PDF: {}", e.message());
    // StorageFile chỉ nhận đường dẫn tuyệt đối.
    let path = std::path::absolute(path).map_err(|e| format!("đường dẫn không hợp lệ: {e}"))?;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_path()))
        .and_then(|op| op.join())
        .map_err(fail)?;
    let doc = PdfDocument::LoadFromFileAsync(&file)
        .and_then(|op| op.join())
        .map_err(fail)?;
    Ok(Box::new(WinPdf { doc }))
}

impl PdfPages for WinPdf {
    fn count(&self) -> u32 {
        self.doc.PageCount().unwrap_or(0)
    }

    fn render(&self, index: u32) -> Result<DynamicImage, String> {
        let bytes = render_page(&self.doc, index)
            .map_err(|e| format!("không render được trang: {}", e.message()))?;
        image::load_from_memory(&bytes).map_err(|e| format!("ảnh render hỏng: {e}"))
    }
}

/// Render trang `index` ở 150 DPI (cạnh dài tối đa 6000 px), trả về byte ảnh đã mã hoá
/// (PNG theo mặc định của WinRT).
fn render_page(doc: &PdfDocument, index: u32) -> windows::core::Result<Vec<u8>> {
    let page = doc.GetPage(index)?;
    // Kích thước trang tính bằng DIP (1/96 inch), đã tính cả xoay trang.
    let size = page.Size()?;
    let (width, height) = render_size(f64::from(size.Width), f64::from(size.Height));
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(width)?;
    options.SetDestinationHeight(height)?;

    let stream = InMemoryRandomAccessStream::new()?;
    page.RenderWithOptionsToStreamAsync(&stream, &options)?
        .join()?;
    let _ = page.Close();

    let len = u32::try_from(stream.Size()?).unwrap_or(u32::MAX);
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let loaded = reader.LoadAsync(len)?.join()?;
    let mut bytes = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut bytes)?;
    Ok(bytes)
}
