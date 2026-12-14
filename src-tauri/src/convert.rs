//! Chuyển đổi file đang chọn: ảnh ↔ ảnh, gộp ảnh thành PDF, PDF thành ảnh.
//!
//! Phần lớn là logic thuần (giải mã/mã hoá bằng crate `image`, đặt tên file ra không trùng,
//! trình ghi PDF tối giản, câu tóm tắt cho thông báo) nên test được trên mọi hệ điều hành.
//! Riêng đọc PDF (render trang thành ảnh) dùng WinRT `Windows.Data.Pdf`, chỉ có trên Windows.

use std::cmp::Ordering;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use image::codecs::bmp::BmpEncoder;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::imageops::{self, FilterType};
use image::metadata::Orientation;
use image::{
    ColorType, DynamicImage, ExtendedColorType, ImageDecoder, ImageError, ImageReader, Limits, Rgb,
    RgbImage, RgbaImage,
};

use crate::profiles::ConvertTarget;

/// Độ phân giải khi render trang PDF thành ảnh.
const PDF_DPI: f64 = 150.0;
/// Cạnh dài tối đa (px) của ảnh render từ một trang PDF.
const PDF_MAX_SIDE: f64 = 6000.0;
/// Cạnh dài tối đa của trang PDF ghi ra (giới hạn của Acrobat: 200 inch).
const PDF_MAX_PAGE_PT: f64 = 14_400.0;
const JPEG_QUALITY: u8 = 90;
/// Cạnh dài nhất (px) JPG ghi được; trang PDF nhúng ảnh JPG nên cùng giới hạn.
const JPEG_MAX_SIDE: u32 = 65_535;
/// Cạnh dài nhất (px) WEBP ghi được.
const WEBP_MAX_SIDE: u32 = 16_384;
/// Các cỡ trong một file ICO.
const ICO_SIZES: [u32; 4] = [16, 32, 48, 256];
/// Số lỗi nêu tên trong thông báo; còn lại gộp thành "và N lỗi khác".
const TOAST_ERRORS: usize = 2;

/// Kết quả một lần chuyển đổi.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// Câu tóm tắt hiện trong thông báo của Windows.
    pub summary: String,
    /// Lỗi của từng file, dạng "tên file — lý do", để ghi vào Nhật ký.
    pub errors: Vec<String>,
}

impl Report {
    /// Bộ giải mã gặp lỗi nặng (panic) giữa chừng: các file đã chuyển xong vẫn giữ nguyên.
    pub fn crashed() -> Self {
        let why =
            "gặp lỗi khi đọc file (có thể file bị hỏng); các file đã chuyển xong vẫn được giữ";
        Self {
            summary: format!("Chuyển đổi dừng giữa chừng: {why}."),
            errors: vec![format!("Chuyển đổi dừng giữa chừng — {why}")],
        }
    }
}

/// Chuẩn bị thread chuyển đổi (WinRT cần COM). Gọi một lần, trên thread sẽ gọi `run`.
pub fn init_thread() {
    platform::init_thread();
}

/// Chuyển các file `files` sang định dạng `to`. Thư mục bị bỏ qua; file lỗi không làm
/// dừng cả lô. Không bao giờ ghi đè file đã có.
pub fn run(files: &[String], to: ConvertTarget) -> Report {
    run_with(files, to, &platform::open_pdf)
}

// ---------- Đọc PDF (render trang) ----------

/// Các trang của một file PDF đã mở, render được thành ảnh.
pub(crate) trait PdfPages {
    fn count(&self) -> u32;
    /// Ảnh của trang `index` (đếm từ 0).
    fn render(&self, index: u32) -> Result<DynamicImage, String>;
}

/// Hàm mở một file PDF để render: WinRT trên Windows, bản giả trong test.
type OpenPdf<'a> = &'a dyn Fn(&Path) -> Result<Box<dyn PdfPages>, String>;

/// Kích thước ảnh (px) khi render trang cỡ `width`×`height` DIP (1/96 inch) ở 150 DPI,
/// cạnh dài không quá 6000 px.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn render_size(width: f64, height: f64) -> (u32, u32) {
    let mut scale = PDF_DPI / 96.0;
    let long = width.max(height) * scale;
    if long > PDF_MAX_SIDE {
        scale *= PDF_MAX_SIDE / long;
    }
    let px = |v: f64| (v * scale).round().clamp(1.0, PDF_MAX_SIDE) as u32;
    (px(width), px(height))
}

// ---------- Phân loại đầu vào ----------

/// Loại file đầu vào, nhận theo phần mở rộng (không phân biệt hoa thường).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    /// Ảnh; kèm định dạng đích trùng với nó (chuyển sang chính nó thì bỏ qua).
    Image(Option<ConvertTarget>),
    Pdf,
}

fn classify(path: &Path) -> Result<Input, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => Ok(Input::Image(Some(ConvertTarget::Png))),
        "jpg" | "jpeg" => Ok(Input::Image(Some(ConvertTarget::Jpg))),
        "webp" => Ok(Input::Image(Some(ConvertTarget::Webp))),
        "bmp" => Ok(Input::Image(Some(ConvertTarget::Bmp))),
        "ico" => Ok(Input::Image(Some(ConvertTarget::Ico))),
        // JFIF/JPE là JPEG đuôi khác (Edge, Chrome hay lưu ảnh kiểu này): đổi sang JPG có ích.
        "gif" | "tif" | "tiff" | "jfif" | "jpe" => Ok(Input::Image(None)),
        "pdf" => Ok(Input::Pdf),
        "" => Err("không rõ định dạng (file không có phần mở rộng)".into()),
        other => Err(format!("chưa hỗ trợ định dạng {}", other.to_uppercase())),
    }
}

/// So sánh tên file kiểu File Explorer: không phân biệt hoa thường, cụm chữ số so theo
/// giá trị số ("2.png" đứng trước "10.png", "Ảnh 2" trước "Ảnh 10").
/// Trên Windows dùng thẳng `StrCmpLogicalW` của Explorer (đúng cả chữ có dấu); hàm này
/// dành cho nền tảng khác và test.
#[cfg_attr(windows, allow(dead_code))]
fn natural_cmp(a: &str, b: &str) -> Ordering {
    fn digits(it: &mut std::iter::Peekable<std::str::Chars>) -> String {
        let mut s = String::new();
        while let Some(c) = it.next_if(char::is_ascii_digit) {
            s.push(c);
        }
        s
    }
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        let ord = match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let (m, n) = (digits(&mut x), digits(&mut y));
                let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                m.len().cmp(&n.len()).then_with(|| m.cmp(n))
            }
            (Some(c), Some(d)) => {
                x.next();
                y.next();
                c.to_lowercase().cmp(d.to_lowercase())
            }
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
}

/// Sắp xếp chèn ổn định. `sort_by` của Rust có thể panic khi hàm so sánh không bắc cầu,
/// mà `StrCmpLogicalW` (so theo ngôn ngữ) không cam kết điều đó. Vùng chọn vốn nhỏ nên
/// O(n²) không đáng kể.
fn insertion_sort<T>(items: &mut [T], mut less: impl FnMut(&T, &T) -> bool) {
    for i in 1..items.len() {
        let mut j = i;
        while j > 0 && less(&items[j], &items[j - 1]) {
            items.swap(j, j - 1);
            j -= 1;
        }
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn stem_of(path: &Path) -> String {
    path.file_stem()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into())
}

fn dir_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

// ---------- Ghi file không ghi đè ----------

/// `<stem>.<ext>`, hoặc `<stem> (n).<ext>` khi `n > 0`; không có `ext` thì là tên thư mục.
fn numbered(stem: &str, n: u32, ext: Option<&str>) -> String {
    let base = if n == 0 {
        stem.to_string()
    } else {
        format!("{stem} ({n})")
    };
    match ext {
        Some(ext) => format!("{base}.{ext}"),
        None => base,
    }
}

const MAX_NUMBER: u32 = 10_000;

/// Ghi `bytes` vào `<dir>/<stem>.<ext>`; trùng tên thì `<stem> (1).<ext>`, `(2)`…
fn write_new(dir: &Path, stem: &str, ext: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    for n in 0..MAX_NUMBER {
        let path = dir.join(numbered(stem, n, Some(ext)));
        if path.exists() {
            continue;
        }
        // `create_new` thất bại nếu file vừa xuất hiện: không bao giờ ghi đè.
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("không ghi được {}: {e}", name_of(&path))),
        };
        if let Err(e) = file.write_all(bytes) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(format!("không ghi được {}: {e}", name_of(&path)));
        }
        return Ok(path);
    }
    Err(format!("đã có quá nhiều file tên {stem}.{ext}"))
}

/// Tạo thư mục mới `<dir>/<name>`; trùng tên thì `<name> (1)`, `(2)`…
fn create_new_dir(dir: &Path, name: &str) -> Result<PathBuf, String> {
    for n in 0..MAX_NUMBER {
        let path = dir.join(numbered(name, n, None));
        if path.exists() {
            continue;
        }
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("không tạo được thư mục {}: {e}", name_of(&path))),
        }
    }
    Err(format!("đã có quá nhiều thư mục tên {name}"))
}

// ---------- Đọc và mã hoá ảnh ----------

fn image_error(e: ImageError) -> String {
    match e {
        ImageError::Unsupported(_) => "định dạng ảnh không được hỗ trợ".into(),
        ImageError::Decoding(_) => "file ảnh hỏng hoặc sai định dạng".into(),
        ImageError::Limits(_) => "ảnh quá lớn".into(),
        ImageError::IoError(e) => format!("không đọc được file: {e}"),
        other => other.to_string(),
    }
}

/// Đọc ảnh (nhận định dạng theo nội dung file), xoay đúng chiều theo EXIF.
/// GIF động chỉ lấy khung đầu; ICO lấy cỡ lớn nhất.
fn load_image(path: &Path) -> Result<DynamicImage, String> {
    let reader = ImageReader::open(path)
        .and_then(ImageReader::with_guessed_format)
        .map_err(|e| format!("không đọc được file: {e}"))?;
    let mut decoder = reader.into_decoder().map_err(image_error)?;
    // `into_decoder` không tự giữ giới hạn bộ nhớ như `ImageReader::decode`: file chỉ vài
    // chục byte nhưng khai báo ảnh 60000×60000 sẽ làm app xin hơn 10 GB RAM và tắt ngang.
    // Kiểm tra trước khi cấp phát, cùng mức mặc định của crate `image` (512 MB).
    Limits::default()
        .reserve(decoder.total_bytes())
        .map_err(image_error)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(image_error)?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Bỏ kênh alpha bằng cách lót nền trắng (JPG, BMP và trang PDF không có trong suốt).
fn flatten(img: &DynamicImage) -> RgbImage {
    if !img.has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let mut out = RgbImage::new(rgba.width(), rgba.height());
    for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
        let [r, g, b, a] = src.0;
        let a = u32::from(a);
        let mix = |c: u8| ((u32::from(c) * a + 255 * (255 - a) + 127) / 255) as u8;
        *dst = Rgb([mix(r), mix(g), mix(b)]);
    }
    out
}

/// Lỗi của crate `image` có thể xuống dòng; gộp lại một dòng cho thông báo và Nhật ký.
fn one_line(e: &ImageError) -> String {
    e.to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Ảnh vượt cỡ tối đa của định dạng đích: báo rõ thay cho lỗi tiếng Anh của bộ mã hoá.
fn check_side(img: &DynamicImage, max: u32, to: ConvertTarget) -> Result<(), String> {
    if img.width().max(img.height()) > max {
        return Err(format!(
            "ảnh {}×{} px quá lớn cho {} (mỗi cạnh tối đa {max} px)",
            img.width(),
            img.height(),
            to.label()
        ));
    }
    Ok(())
}

fn encode_jpeg(img: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
        .encode_image(&flatten(img))
        .map_err(|e| format!("không mã hoá được JPG: {}", one_line(&e)))?;
    Ok(out)
}

/// ICO nhiều cỡ: mỗi cỡ thu nhỏ giữ tỉ lệ, đệm trong suốt cho vuông.
fn encode_ico(img: &DynamicImage) -> Result<Vec<u8>, String> {
    let fail = |e: ImageError| format!("không mã hoá được ICO: {}", one_line(&e));
    let mut frames = Vec::with_capacity(ICO_SIZES.len());
    for size in ICO_SIZES {
        let fitted = img.resize(size, size, FilterType::Lanczos3).to_rgba8();
        let mut square = RgbaImage::new(size, size);
        let x = (size - fitted.width().min(size)) / 2;
        let y = (size - fitted.height().min(size)) / 2;
        imageops::replace(&mut square, &fitted, i64::from(x), i64::from(y));
        frames.push(
            IcoFrame::as_png(square.as_raw(), size, size, ExtendedColorType::Rgba8)
                .map_err(fail)?,
        );
    }
    let mut out = Vec::new();
    IcoEncoder::new(&mut out)
        .encode_images(&frames)
        .map_err(fail)?;
    Ok(out)
}

/// Mã hoá ảnh sang định dạng đích (trừ PDF, xử lý riêng).
fn encode(img: &DynamicImage, to: ConvertTarget) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let result = match to {
        ConvertTarget::Jpg => {
            check_side(img, JPEG_MAX_SIDE, to)?;
            return encode_jpeg(img);
        }
        ConvertTarget::Ico => return encode_ico(img),
        ConvertTarget::Pdf => return Err("ảnh lẻ không ghi ra PDF".into()),
        ConvertTarget::Png => match img.color() {
            ColorType::L8
            | ColorType::La8
            | ColorType::Rgb8
            | ColorType::Rgba8
            | ColorType::L16
            | ColorType::La16
            | ColorType::Rgb16
            | ColorType::Rgba16 => img.write_with_encoder(PngEncoder::new(&mut out)),
            _ => DynamicImage::ImageRgba8(img.to_rgba8())
                .write_with_encoder(PngEncoder::new(&mut out)),
        },
        // Crate `image` chỉ mã hoá WEBP lossless.
        ConvertTarget::Webp => {
            check_side(img, WEBP_MAX_SIDE, to)?;
            let img = if img.has_alpha() {
                DynamicImage::ImageRgba8(img.to_rgba8())
            } else {
                DynamicImage::ImageRgb8(img.to_rgb8())
            };
            img.write_with_encoder(WebPEncoder::new_lossless(&mut out))
        }
        ConvertTarget::Bmp => {
            DynamicImage::ImageRgb8(flatten(img)).write_with_encoder(BmpEncoder::new(&mut out))
        }
    };
    result.map_err(|e| format!("không mã hoá được {}: {}", to.label(), one_line(&e)))?;
    Ok(out)
}

// ---------- Trình ghi PDF tối giản ----------

/// Một trang PDF: một ảnh JPEG phủ kín trang.
#[derive(Debug, Clone)]
pub(crate) struct PdfImage {
    pub jpeg: Vec<u8>,
    /// Kích thước ảnh, px.
    pub width: u32,
    pub height: u32,
}

impl PdfImage {
    fn from_image(img: &DynamicImage) -> Result<Self, String> {
        check_side(img, JPEG_MAX_SIDE, ConvertTarget::Pdf)?;
        Ok(Self {
            jpeg: encode_jpeg(img)?,
            width: img.width(),
            height: img.height(),
        })
    }
}

/// Số trong PDF: tối đa 2 chữ số thập phân, bỏ số 0 thừa.
fn pdf_num(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Ghi file PDF 1.4: mỗi ảnh một trang, khổ trang = kích thước ảnh ở 96 DPI (px × 0,75 pt).
/// Đối tượng: 1 = Catalog, 2 = Pages, rồi mỗi trang 3 đối tượng (Page, ảnh, nội dung).
pub(crate) fn write_pdf(pages: &[PdfImage]) -> Vec<u8> {
    fn object(out: &mut Vec<u8>, offsets: &mut Vec<usize>, dict: &str, stream: Option<&[u8]>) {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{dict}\n", offsets.len()).as_bytes());
        if let Some(data) = stream {
            out.extend_from_slice(b"stream\n");
            out.extend_from_slice(data);
            out.extend_from_slice(b"\nendstream\n");
        }
        out.extend_from_slice(b"endobj\n");
    }

    let mut out: Vec<u8> = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    // Dòng thứ hai có byte > 127 để các công cụ biết đây là file nhị phân.
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 3 + 3 * i))
        .collect();
    object(
        &mut out,
        &mut offsets,
        "<< /Type /Catalog /Pages 2 0 R >>",
        None,
    );
    object(
        &mut out,
        &mut offsets,
        &format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        ),
        None,
    );
    for (i, page) in pages.iter().enumerate() {
        let id = 3 + 3 * i;
        let mut w = f64::from(page.width) * 0.75;
        let mut h = f64::from(page.height) * 0.75;
        let long = w.max(h);
        if long > PDF_MAX_PAGE_PT {
            w *= PDF_MAX_PAGE_PT / long;
            h *= PDF_MAX_PAGE_PT / long;
        }
        let (w, h) = (pdf_num(w), pdf_num(h));
        object(
            &mut out,
            &mut offsets,
            &format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] \
                 /Resources << /XObject << /Im0 {} 0 R >> >> /Contents {} 0 R >>",
                id + 1,
                id + 2
            ),
            None,
        );
        object(
            &mut out,
            &mut offsets,
            &format!(
                "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB \
                 /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>",
                page.width,
                page.height,
                page.jpeg.len()
            ),
            Some(&page.jpeg),
        );
        let content = format!("q {w} 0 0 {h} 0 0 cm /Im0 Do Q");
        object(
            &mut out,
            &mut offsets,
            &format!("<< /Length {} >>", content.len()),
            Some(content.as_bytes()),
        );
    }

    // Bảng xref: mỗi dòng đúng 20 byte.
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for off in &offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    out
}

// ---------- Chạy một lô ----------

/// Một file đã chuyển xong.
#[derive(Debug, Clone, PartialEq)]
enum Done {
    /// Ra một file (ảnh → ảnh, PDF một trang → ảnh).
    File { src: String },
    /// PDF nhiều trang → thư mục ảnh.
    Pages {
        src: String,
        pages: u32,
        folder: String,
    },
}

/// File PDF gộp từ ảnh.
#[derive(Debug, Clone, PartialEq)]
struct Merged {
    /// Số ảnh đã gộp (số trang).
    pages: usize,
    /// Tên ảnh đầu tiên.
    first: String,
    /// Tên file PDF ghi ra.
    out: String,
}

/// Tình hình một lô, để viết câu tóm tắt.
#[derive(Debug, Clone, PartialEq)]
struct Tally {
    to: ConvertTarget,
    /// Số file được chọn (không tính thư mục).
    total: usize,
    done: Vec<Done>,
    /// Gộp ảnh thành PDF.
    merged: Option<Merged>,
    /// Tên các file đã ở sẵn định dạng đích.
    skipped: Vec<String>,
    /// (tên file, lý do).
    errors: Vec<(String, String)>,
}

impl Tally {
    fn new(to: ConvertTarget) -> Self {
        Self {
            to,
            total: 0,
            done: Vec::new(),
            merged: None,
            skipped: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn fail(&mut self, path: &Path, reason: String) {
        self.errors.push((name_of(path), reason));
    }

    fn report(&self) -> Report {
        Report {
            summary: summarize(self),
            errors: self
                .errors
                .iter()
                .map(|(name, why)| format!("{name} — {why}"))
                .collect(),
        }
    }
}

fn run_with(files: &[String], to: ConvertTarget, open_pdf: OpenPdf) -> Report {
    let mut paths: Vec<PathBuf> = files
        .iter()
        .map(PathBuf::from)
        .filter(|p| !p.is_dir())
        .collect();
    // Thứ tự trang khi gộp PDF: theo tên file như File Explorer, cùng tên thì theo đường dẫn.
    insertion_sort(&mut paths, |a, b| {
        platform::compare_names(&name_of(a), &name_of(b))
            .then_with(|| platform::compare_names(&a.to_string_lossy(), &b.to_string_lossy()))
            == Ordering::Less
    });

    let mut tally = Tally::new(to);
    tally.total = paths.len();
    let mut images: Vec<PathBuf> = Vec::new();
    let mut pdfs: Vec<PathBuf> = Vec::new();
    for path in paths {
        match classify(&path) {
            Err(why) => tally.fail(&path, why),
            Ok(Input::Image(Some(same))) if same == to => tally.skipped.push(name_of(&path)),
            Ok(Input::Pdf) if to == ConvertTarget::Pdf => tally.skipped.push(name_of(&path)),
            Ok(Input::Image(_)) => images.push(path),
            Ok(Input::Pdf) => pdfs.push(path),
        }
    }

    if to == ConvertTarget::Pdf {
        merge_to_pdf(&images, &mut tally);
    } else {
        for path in &images {
            match load_image(path)
                .and_then(|img| encode(&img, to))
                .and_then(|bytes| write_new(dir_of(path), &stem_of(path), to.ext(), &bytes))
            {
                Ok(_) => tally.done.push(Done::File { src: name_of(path) }),
                Err(why) => tally.fail(path, why),
            }
        }
    }
    for path in &pdfs {
        match pdf_to_images(path, to, open_pdf) {
            Ok(done) => tally.done.push(done),
            Err(why) => tally.fail(path, why),
        }
    }
    tally.report()
}

/// Gộp mọi ảnh (đã sắp xếp) thành một PDF đặt cạnh ảnh đầu tiên đọc được.
fn merge_to_pdf(images: &[PathBuf], tally: &mut Tally) {
    let mut pages = Vec::new();
    let mut first: Option<&PathBuf> = None;
    for path in images {
        match load_image(path).and_then(|img| PdfImage::from_image(&img)) {
            Ok(page) => {
                pages.push(page);
                first.get_or_insert(path);
            }
            Err(why) => tally.fail(path, why),
        }
    }
    let Some(first) = first else {
        return;
    };
    match write_new(dir_of(first), &stem_of(first), "pdf", &write_pdf(&pages)) {
        Ok(out) => {
            tally.merged = Some(Merged {
                pages: pages.len(),
                first: name_of(first),
                out: name_of(&out),
            })
        }
        Err(why) => tally.fail(first, why),
    }
}

/// Render từng trang PDF thành ảnh. Một trang: `<tên>.<đuôi>` cạnh file; nhiều trang:
/// thư mục `<tên>` chứa `<tên> - trang 01.<đuôi>`…
fn pdf_to_images(path: &Path, to: ConvertTarget, open_pdf: OpenPdf) -> Result<Done, String> {
    if to == ConvertTarget::Ico {
        return Err("PDF không chuyển được sang ICO".into());
    }
    let doc = open_pdf(path)?;
    let count = doc.count();
    let (dir, stem) = (dir_of(path), stem_of(path));
    let page_bytes = |i: u32| {
        doc.render(i).and_then(|img| encode(&img, to)).map_err(|e| {
            if count > 1 {
                format!("trang {}: {e}", i + 1)
            } else {
                e
            }
        })
    };
    match count {
        0 => Err("PDF không có trang nào".into()),
        1 => {
            write_new(dir, &stem, to.ext(), &page_bytes(0)?)?;
            Ok(Done::File { src: name_of(path) })
        }
        _ => {
            let folder = create_new_dir(dir, &stem)?;
            let width = count.to_string().len().max(2);
            for i in 0..count {
                let name = format!("{stem} - trang {:0width$}", i + 1);
                write_new(&folder, &name, to.ext(), &page_bytes(i)?)?;
            }
            Ok(Done::Pages {
                src: name_of(path),
                pages: count,
                folder: name_of(&folder),
            })
        }
    }
}

// ---------- Câu tóm tắt ----------

/// Câu hiện trong thông báo, ví dụ "Đã chuyển 3 file sang JPG." hoặc
/// "Đã chuyển 2/3 file sang PNG. Lỗi: a.heic — chưa hỗ trợ định dạng HEIC."
fn summarize(t: &Tally) -> String {
    let fmt = t.to.label();
    if t.total == 0 {
        return "Không có file nào để chuyển (thư mục không chuyển được).".into();
    }
    let attempted = t.total - t.skipped.len();
    let mut s = if attempted == 0 {
        // Mọi file đã ở sẵn định dạng đích.
        if let [one] = t.skipped.as_slice() {
            format!("Không có gì để chuyển: {one} đã là {fmt}.")
        } else {
            format!(
                "Không có gì để chuyển: {} file đã là {fmt}.",
                t.skipped.len()
            )
        }
    } else if t.to == ConvertTarget::Pdf {
        match &t.merged {
            Some(m) if m.pages == 1 && attempted == 1 => {
                format!("Đã chuyển {} thành {}.", m.first, m.out)
            }
            Some(m) if m.pages == attempted => format!("Đã gộp {} ảnh thành {}.", m.pages, m.out),
            Some(m) => format!("Đã gộp {}/{attempted} ảnh thành {}.", m.pages, m.out),
            None => "Không gộp được ảnh nào thành PDF.".into(),
        }
    } else {
        let ok = t.done.len();
        match t.done.as_slice() {
            [Done::File { src }] if attempted == 1 => format!("Đã chuyển {src} sang {fmt}."),
            [Done::Pages { src, pages, folder }] if attempted == 1 => {
                format!("Đã chuyển {src} thành {pages} ảnh {fmt} (thư mục {folder}).")
            }
            _ if ok == attempted => format!("Đã chuyển {ok} file sang {fmt}."),
            _ if ok > 0 => format!("Đã chuyển {ok}/{attempted} file sang {fmt}."),
            _ => format!("Không chuyển được file nào sang {fmt}."),
        }
    };

    if attempted > 0 {
        match t.skipped.as_slice() {
            [] => {}
            [one] => s.push_str(&format!(" Bỏ qua {one} (đã là {fmt}).")),
            many => s.push_str(&format!(" Bỏ qua {} file đã là {fmt}.", many.len())),
        }
    }
    if !t.errors.is_empty() {
        let shown: Vec<String> = t
            .errors
            .iter()
            .take(TOAST_ERRORS)
            .map(|(name, why)| format!("{name} — {}", why.trim_end_matches('.')))
            .collect();
        s.push_str(" Lỗi: ");
        s.push_str(&shown.join("; "));
        let more = t.errors.len().saturating_sub(TOAST_ERRORS);
        if more > 0 {
            s.push_str(&format!("; và {more} lỗi khác"));
        }
        s.push('.');
    }
    s
}

#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as platform;

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

    use super::PdfPages;

    pub fn init_thread() {}

    pub fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
        super::natural_cmp(a, b)
    }

    pub fn open_pdf(_path: &Path) -> Result<Box<dyn PdfPages>, String> {
        Err("đọc PDF chỉ chạy được trên Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("radial-convert-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn save(dir: &Path, name: &str, img: &DynamicImage) -> String {
        let path = dir.join(name);
        img.save(&path).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// Ảnh `w`×`h`: nửa trái trong suốt, nửa phải xanh dương đặc.
    fn half_transparent(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_fn(w, h, |x, _| {
            if x < w / 2 {
                Rgba([255, 0, 0, 0])
            } else {
                Rgba([0, 0, 255, 255])
            }
        }))
    }

    fn solid(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_pixel(w, h, Rgb([30, 160, 90])))
    }

    fn find(hay: &[u8], needle: &[u8]) -> Vec<usize> {
        hay.windows(needle.len())
            .enumerate()
            .filter(|(_, w)| *w == needle)
            .map(|(i, _)| i)
            .collect()
    }

    /// Kiểm tra cấu trúc file PDF; trả về MediaBox của từng trang theo thứ tự.
    fn check_pdf(bytes: &[u8]) -> Vec<(String, String)> {
        assert!(bytes.starts_with(b"%PDF-1.4\n%"));
        assert!(bytes.ends_with(b"%%EOF\n"));
        let tail = String::from_utf8_lossy(&bytes[bytes.len() - 40..]).into_owned();
        let xref: usize = tail
            .split("startxref\n")
            .nth(1)
            .and_then(|t| t.lines().next())
            .unwrap()
            .parse()
            .unwrap();
        assert!(bytes[xref..].starts_with(b"xref\n0 "));
        let head = String::from_utf8_lossy(&bytes[xref..]).into_owned();
        let size: usize = head.lines().nth(1).unwrap()[2..].parse().unwrap();
        let table = xref + "xref\n".len() + format!("0 {size}\n").len();
        assert_eq!(&bytes[table..table + 20], b"0000000000 65535 f \n");
        for k in 1..size {
            let entry = &bytes[table + 20 * k..table + 20 * (k + 1)];
            assert!(
                entry.ends_with(b" 00000 n \n"),
                "dòng xref {k} phải dài 20 byte"
            );
            let off: usize = std::str::from_utf8(&entry[..10]).unwrap().parse().unwrap();
            assert!(
                bytes[off..].starts_with(format!("{k} 0 obj\n").as_bytes()),
                "xref của đối tượng {k} sai offset"
            );
        }
        assert!(head.contains(&format!("/Size {size} /Root 1 0 R")));

        // Độ dài khai báo của mọi stream khớp số byte thật.
        for start in find(bytes, b"stream\n") {
            if start >= 3 && &bytes[start - 3..start] == b"end" {
                continue;
            }
            let dict = String::from_utf8_lossy(&bytes[start.saturating_sub(300)..start]);
            let len: usize = dict
                .rsplit("/Length ")
                .next()
                .unwrap()
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap()
                .parse()
                .unwrap();
            let data = start + "stream\n".len();
            assert!(bytes[data + len..].starts_with(b"\nendstream\n"));
        }

        let pages = find(bytes, b"/Type /Page ");
        let count = format!("/Count {} ", pages.len());
        assert_eq!(find(bytes, count.as_bytes()).len(), 1);
        pages
            .into_iter()
            .map(|at| {
                let text = String::from_utf8_lossy(&bytes[at..at + 120]).into_owned();
                let media = text.split("/MediaBox [0 0 ").nth(1).unwrap();
                let mut it = media.split([' ', ']']);
                (
                    it.next().unwrap().to_string(),
                    it.next().unwrap().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn png_with_alpha_to_jpg_gets_white_background() {
        let dir = temp_dir("jpg");
        let src = save(&dir, "logo.png", &half_transparent(8, 4));
        let report = run(&[src], ConvertTarget::Jpg);
        assert_eq!(report.summary, "Đã chuyển logo.png sang JPG.");
        assert!(report.errors.is_empty());

        let out = image::open(dir.join("logo.jpg")).unwrap().to_rgb8();
        assert_eq!(out.dimensions(), (8, 4));
        let left = out.get_pixel(0, 1).0;
        assert!(
            left.iter().all(|&c| c > 240),
            "phần trong suốt lót trắng: {left:?}"
        );
        let right = out.get_pixel(7, 1).0;
        assert!(
            right[2] > 200 && right[0] < 50,
            "phần đặc giữ màu: {right:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bmp_flattens_and_webp_keeps_alpha() {
        let dir = temp_dir("bmp-webp");
        let src = save(&dir, "a.png", &half_transparent(6, 2));
        run(std::slice::from_ref(&src), ConvertTarget::Bmp);
        run(&[src], ConvertTarget::Webp);

        let bmp = image::open(dir.join("a.bmp")).unwrap();
        assert!(!bmp.has_alpha());
        assert_eq!(bmp.to_rgb8().get_pixel(0, 0).0, [255, 255, 255]);

        let webp = fs::read(dir.join("a.webp")).unwrap();
        assert_eq!(image::guess_format(&webp).unwrap(), ImageFormat::WebP);
        let webp = image::load_from_memory(&webp).unwrap().to_rgba8();
        assert_eq!(webp.get_pixel(0, 0).0[3], 0, "WEBP lossless giữ trong suốt");
        assert_eq!(webp.get_pixel(5, 0).0, [0, 0, 255, 255]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_gif_tiff_ico_and_wrong_extension() {
        let dir = temp_dir("inputs");
        let img = solid(5, 3);
        let gif = save(&dir, "a.gif", &img);
        let tif = save(&dir, "b.tiff", &img);
        // Ảnh PNG nhưng đặt đuôi .jpg: nhận theo nội dung file.
        let mislabeled = dir.join("c.jpg");
        img.save_with_format(&mislabeled, ImageFormat::Png).unwrap();
        let report = run(
            &[gif, tif, mislabeled.to_string_lossy().into_owned()],
            ConvertTarget::Png,
        );
        assert_eq!(report.summary, "Đã chuyển 3 file sang PNG.");
        for name in ["a.png", "b.png", "c.png"] {
            assert_eq!(image::open(dir.join(name)).unwrap().width(), 5, "{name}");
        }

        // ICO vào: lấy cỡ lớn nhất.
        let ico = save(&dir, "d.png", &solid(64, 64));
        run(&[ico], ConvertTarget::Ico);
        let back = dir.join("d.ico");
        let report = run(&[back.to_string_lossy().into_owned()], ConvertTarget::Bmp);
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(image::open(dir.join("d.bmp")).unwrap().width(), 256);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ico_has_four_square_sizes() {
        let dir = temp_dir("ico");
        // Ảnh ngang 40×20: mỗi cỡ thu nhỏ giữ tỉ lệ rồi đệm trong suốt trên và dưới.
        let src = save(&dir, "nut.png", &solid(40, 20));
        let report = run(&[src], ConvertTarget::Ico);
        assert_eq!(report.summary, "Đã chuyển nut.png sang ICO.");

        let bytes = fs::read(dir.join("nut.ico")).unwrap();
        assert_eq!(&bytes[..6], &[0, 0, 1, 0, 4, 0], "ICO có 4 cỡ");
        let widths: Vec<u8> = (0..4).map(|i| bytes[6 + 16 * i]).collect();
        assert_eq!(widths, [16, 32, 48, 0], "256 ghi là 0");
        let heights: Vec<u8> = (0..4).map(|i| bytes[7 + 16 * i]).collect();
        assert_eq!(heights, widths, "mọi cỡ đều vuông");

        // Khung 16 px: ảnh 16×8 nằm giữa, hàng trên cùng trong suốt.
        let at = |i: usize, o: usize| {
            u32::from_le_bytes(
                bytes[6 + 16 * i + o..6 + 16 * i + o + 4]
                    .try_into()
                    .unwrap(),
            ) as usize
        };
        let (len, off) = (at(0, 8), at(0, 12));
        let frame = image::load_from_memory(&bytes[off..off + len])
            .unwrap()
            .to_rgba8();
        assert_eq!(frame.dimensions(), (16, 16));
        assert_eq!(frame.get_pixel(8, 0).0[3], 0);
        assert_eq!(frame.get_pixel(8, 8).0, [30, 160, 90, 255]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn never_overwrites_existing_files() {
        let dir = temp_dir("names");
        let src = save(&dir, "anh.png", &solid(4, 4));
        fs::write(dir.join("anh.jpg"), b"cu").unwrap();
        fs::write(dir.join("anh (1).jpg"), b"cu nua").unwrap();
        // Thư mục trùng tên file cũng không bị đụng tới.
        fs::create_dir(dir.join("anh (2).jpg")).unwrap();
        run(std::slice::from_ref(&src), ConvertTarget::Jpg);
        assert_eq!(fs::read(dir.join("anh.jpg")).unwrap(), b"cu");
        assert_eq!(fs::read(dir.join("anh (1).jpg")).unwrap(), b"cu nua");
        assert!(image::open(dir.join("anh (3).jpg")).is_ok());

        run(&[src], ConvertTarget::Jpg);
        assert!(dir.join("anh (4).jpg").exists());

        assert_eq!(numbered("a", 0, Some("png")), "a.png");
        assert_eq!(numbered("a", 2, Some("png")), "a (2).png");
        assert_eq!(numbered("a", 1, None), "a (1)");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_same_format_dirs_and_reports_errors() {
        let dir = temp_dir("mixed");
        let a = save(&dir, "a.png", &solid(3, 3));
        let b = save(&dir, "b.png", &solid(3, 3));
        let heic = dir.join("x.heic");
        fs::write(&heic, b"khong phai anh").unwrap();
        let folder = dir.join("thu muc");
        fs::create_dir(&folder).unwrap();
        let files = [
            a.clone(),
            heic.to_string_lossy().into_owned(),
            b,
            folder.to_string_lossy().into_owned(),
        ];

        let report = run(&files, ConvertTarget::Jpg);
        assert_eq!(
            report.summary,
            "Đã chuyển 2/3 file sang JPG. Lỗi: x.heic — chưa hỗ trợ định dạng HEIC."
        );
        assert_eq!(report.errors, ["x.heic — chưa hỗ trợ định dạng HEIC"]);

        // jpeg → jpg là cùng định dạng: bỏ qua.
        let jpeg = dir.join("c.jpeg");
        solid(3, 3)
            .save_with_format(&jpeg, ImageFormat::Jpeg)
            .unwrap();
        let report = run(&[jpeg.to_string_lossy().into_owned()], ConvertTarget::Jpg);
        assert_eq!(report.summary, "Không có gì để chuyển: c.jpeg đã là JPG.");
        assert!(!dir.join("c.jpg").exists());

        let report = run(
            &[a, jpeg.to_string_lossy().into_owned()],
            ConvertTarget::Png,
        );
        assert_eq!(
            report.summary,
            "Đã chuyển c.jpeg sang PNG. Bỏ qua a.png (đã là PNG)."
        );

        let report = run(&[folder.to_string_lossy().into_owned()], ConvertTarget::Png);
        assert!(report.summary.starts_with("Không có file nào"));

        // File hỏng có đuôi ảnh.
        let broken = dir.join("hong.png");
        fs::write(&broken, b"khong phai png").unwrap();
        let report = run(&[broken.to_string_lossy().into_owned()], ConvertTarget::Jpg);
        assert_eq!(
            report.summary,
            "Không chuyển được file nào sang JPG. Lỗi: hong.png — file ảnh hỏng hoặc sai định dạng."
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Phần đầu của một file BMP 24 bit cỡ `w`×`h`, không có dữ liệu điểm ảnh.
    fn bmp_header(w: i32, h: i32) -> Vec<u8> {
        let mut b = b"BM".to_vec();
        for v in [54u32, 0, 54, 40] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&w.to_le_bytes());
        b.extend_from_slice(&h.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        b
    }

    #[test]
    fn oversized_images_fail_cleanly() {
        let dir = temp_dir("oversized");
        // File 54 byte khai báo ảnh 20000×10000 (cần 600 MB): báo lỗi, không cấp phát.
        // Khai báo 60000×60000 thì trước đây app xin 10,8 GB RAM rồi tắt ngang.
        let bomb = dir.join("bom.bmp");
        fs::write(&bomb, bmp_header(20_000, 10_000)).unwrap();
        let report = run(&[bomb.to_string_lossy().into_owned()], ConvertTarget::Png);
        assert_eq!(report.errors, ["bom.bmp — ảnh quá lớn"]);

        // Vượt cỡ tối đa của WEBP / JPG: lời báo tiếng Việt, một dòng.
        let wide = save(&dir, "rong.png", &solid(16_385, 1));
        let report = run(std::slice::from_ref(&wide), ConvertTarget::Webp);
        assert_eq!(
            report.errors,
            ["rong.png — ảnh 16385×1 px quá lớn cho WEBP (mỗi cạnh tối đa 16384 px)"]
        );
        assert!(!report.summary.contains('\n'), "{}", report.summary);
        let ok = save(&dir, "vua.png", &solid(16_384, 1));
        assert!(run(&[ok], ConvertTarget::Webp).errors.is_empty());

        let page = PdfImage::from_image(&solid(65_536, 1)).unwrap_err();
        assert_eq!(
            page,
            "ảnh 65536×1 px quá lớn cho PDF (mỗi cạnh tối đa 65535 px)"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_writer_makes_valid_file() {
        let pages = [solid(200, 100), solid(100, 201), half_transparent(4, 4)]
            .iter()
            .map(|img| PdfImage::from_image(img).unwrap())
            .collect::<Vec<_>>();
        let bytes = write_pdf(&pages);
        let boxes = check_pdf(&bytes);
        assert_eq!(
            boxes,
            [
                ("150".to_string(), "75".to_string()),
                ("75".to_string(), "150.75".to_string()),
                ("3".to_string(), "3".to_string()),
            ]
        );
        // Mỗi trang nhúng đúng ảnh JPEG của nó.
        assert_eq!(find(&bytes, b"/Filter /DCTDecode").len(), 3);
        let jpeg = &pages[1].jpeg;
        assert_eq!(find(&bytes, &jpeg[..64]).len(), 1);

        // Ảnh cực lớn: khổ trang giới hạn 14400 pt, ảnh vẫn giữ nguyên độ phân giải.
        let huge = PdfImage {
            jpeg: pages[0].jpeg.clone(),
            width: 40_000,
            height: 20_000,
        };
        let boxes = check_pdf(&write_pdf(&[huge]));
        assert_eq!(boxes, [("14400".to_string(), "7200".to_string())]);
        assert_eq!(pdf_num(75.0), "75");
        assert_eq!(pdf_num(150.75), "150.75");
        assert_eq!(pdf_num(0.5), "0.5");
    }

    #[test]
    fn merges_images_into_one_pdf_in_natural_order() {
        let dir = temp_dir("merge");
        let files = vec![
            save(&dir, "Ảnh 10.png", &solid(40, 40)),
            save(&dir, "Ảnh 2.png", &solid(20, 40)),
            save(&dir, "Ảnh 1.png", &half_transparent(40, 20)),
        ];
        fs::write(dir.join("Ảnh 1.pdf"), b"cu").unwrap();
        let report = run(&files, ConvertTarget::Pdf);
        assert_eq!(report.summary, "Đã gộp 3 ảnh thành Ảnh 1 (1).pdf.");
        assert_eq!(fs::read(dir.join("Ảnh 1.pdf")).unwrap(), b"cu");

        let boxes = check_pdf(&fs::read(dir.join("Ảnh 1 (1).pdf")).unwrap());
        let sizes: Vec<(&str, &str)> = boxes.iter().map(|(w, h)| (&w[..], &h[..])).collect();
        assert_eq!(sizes, [("30", "15"), ("15", "30"), ("30", "30")]);

        // Một ảnh; PDF có sẵn trong danh sách thì bỏ qua; file lỗi vẫn báo.
        let one = save(&dir, "bia.png", &solid(8, 8));
        let pdf = dir.join("Ảnh 1.pdf").to_string_lossy().into_owned();
        let report = run(std::slice::from_ref(&one), ConvertTarget::Pdf);
        assert_eq!(report.summary, "Đã chuyển bia.png thành bia.pdf.");
        let bad = dir.join("z.docx").to_string_lossy().into_owned();
        let report = run(&[one, pdf, bad], ConvertTarget::Pdf);
        assert_eq!(
            report.summary,
            "Đã gộp 1/2 ảnh thành bia (1).pdf. Bỏ qua Ảnh 1.pdf (đã là PDF). \
             Lỗi: z.docx — chưa hỗ trợ định dạng DOCX."
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_orders_by_file_name_across_folders() {
        let dir = temp_dir("merge-names");
        let (a, b) = (dir.join("a"), dir.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        // Desktop có thể gồm file của hai thư mục (Desktop riêng và Desktop chung).
        let files = vec![
            save(&a, "10.png", &solid(40, 40)),
            save(&b, "2.png", &solid(20, 40)),
            save(&a, "1.png", &solid(40, 20)),
        ];
        let report = run(&files, ConvertTarget::Pdf);
        assert_eq!(report.summary, "Đã gộp 3 ảnh thành 1.pdf.");
        let boxes = check_pdf(&fs::read(a.join("1.pdf")).unwrap());
        let widths: Vec<&str> = boxes.iter().map(|(w, _)| &w[..]).collect();
        assert_eq!(widths, ["30", "15", "30"], "1.png, 2.png, 10.png");
        let _ = fs::remove_dir_all(&dir);
    }

    /// PDF giả: trang thứ i là ảnh cỡ `sizes[i]`.
    struct FakePdf(Vec<(u32, u32)>);

    impl PdfPages for FakePdf {
        fn count(&self) -> u32 {
            self.0.len() as u32
        }
        fn render(&self, index: u32) -> Result<DynamicImage, String> {
            let (w, h) = self.0[index as usize];
            Ok(solid(w, h))
        }
    }

    #[test]
    fn pdf_pages_go_into_a_new_folder() {
        let dir = temp_dir("pdf-pages");
        let report_pdf = dir.join("report.pdf");
        fs::write(&report_pdf, b"%PDF").unwrap();
        fs::create_dir(dir.join("report")).unwrap();
        let src = report_pdf.to_string_lossy().into_owned();
        let open_twelve = |_: &Path| Ok(Box::new(FakePdf(vec![(10, 14); 12])) as Box<dyn PdfPages>);

        let report = run_with(std::slice::from_ref(&src), ConvertTarget::Png, &open_twelve);
        assert_eq!(
            report.summary,
            "Đã chuyển report.pdf thành 12 ảnh PNG (thư mục report (1))."
        );
        let folder = dir.join("report (1)");
        let mut names: Vec<String> = fs::read_dir(&folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names.len(), 12);
        assert_eq!(names[0], "report - trang 01.png");
        assert_eq!(names[11], "report - trang 12.png");
        assert_eq!(fs::read_dir(dir.join("report")).unwrap().count(), 0);

        // Một trang: ảnh nằm ngay cạnh file PDF.
        let open_one = |_: &Path| Ok(Box::new(FakePdf(vec![(7, 9)])) as Box<dyn PdfPages>);
        let report = run_with(std::slice::from_ref(&src), ConvertTarget::Jpg, &open_one);
        assert_eq!(report.summary, "Đã chuyển report.pdf sang JPG.");
        assert_eq!(image::open(dir.join("report.jpg")).unwrap().height(), 9);

        // 100 trang: số trang đệm 3 chữ số.
        let open_many = |_: &Path| Ok(Box::new(FakePdf(vec![(2, 2); 100])) as Box<dyn PdfPages>);
        run_with(std::slice::from_ref(&src), ConvertTarget::Bmp, &open_many);
        assert!(dir
            .join("report (2)")
            .join("report - trang 001.bmp")
            .exists());
        assert!(dir
            .join("report (2)")
            .join("report - trang 100.bmp")
            .exists());

        let report = run_with(std::slice::from_ref(&src), ConvertTarget::Ico, &open_one);
        assert_eq!(
            report.errors,
            ["report.pdf — PDF không chuyển được sang ICO"]
        );
        let failing = |_: &Path| Err::<Box<dyn PdfPages>, _>("không mở được PDF: hỏng".into());
        let report = run_with(&[src], ConvertTarget::Png, &failing);
        assert_eq!(report.errors, ["report.pdf — không mở được PDF: hỏng"]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Ghi PDF 2 trang bằng trình ghi của mình rồi render lại bằng WinRT (chạy trên CI Windows).
    #[cfg(windows)]
    #[test]
    fn pdf_round_trip_with_winrt() {
        init_thread();
        let dir = temp_dir("winrt");
        let pages = [solid(200, 100), solid(100, 300)]
            .iter()
            .map(|img| PdfImage::from_image(img).unwrap())
            .collect::<Vec<_>>();
        let path = dir.join("hai trang.pdf");
        fs::write(&path, write_pdf(&pages)).unwrap();

        let doc = platform::open_pdf(&path).unwrap();
        assert_eq!(doc.count(), 2);
        // Ảnh 200×100 px → trang 150×75 pt = 200×100 DIP → ở 150 DPI ra 313×156 px.
        for (i, (w, h)) in [(200.0, 100.0), (100.0, 300.0)].into_iter().enumerate() {
            let img = doc.render(i as u32).unwrap();
            let (ew, eh) = render_size(w, h);
            let near = |a: u32, b: u32| a.abs_diff(b) <= 1;
            assert!(
                near(img.width(), ew) && near(img.height(), eh),
                "trang {}: {}×{}, cần {ew}×{eh}",
                i + 1,
                img.width(),
                img.height()
            );
            let mid = img.to_rgb8().get_pixel(img.width() / 2, img.height() / 2).0;
            assert!(
                mid[1] > 120 && mid[0] < 80,
                "màu giữa trang {}: {mid:?}",
                i + 1
            );
        }
        drop(doc);

        let report = run(&[path.to_string_lossy().into_owned()], ConvertTarget::Png);
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(
            report.summary,
            "Đã chuyển hai trang.pdf thành 2 ảnh PNG (thư mục hai trang)."
        );
        let folder = dir.join("hai trang");
        let second = image::open(folder.join("hai trang - trang 02.png")).unwrap();
        assert!(
            second.height() > second.width() * 2,
            "trang 2 là trang dọc 1:3"
        );
        let report = run(&[path.to_string_lossy().into_owned()], ConvertTarget::Ico);
        assert_eq!(
            report.errors,
            ["hai trang.pdf — PDF không chuyển được sang ICO"]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(not(windows))]
    #[test]
    fn reading_pdf_needs_windows() {
        let report = run(&["/khong/co/a.pdf".to_string()], ConvertTarget::Png);
        assert_eq!(
            report.errors,
            ["a.pdf — đọc PDF chỉ chạy được trên Windows"]
        );
    }

    #[test]
    fn summary_lists_at_most_two_errors() {
        let mut t = Tally::new(ConvertTarget::Webp);
        t.total = 5;
        t.done.push(Done::File {
            src: "a.png".into(),
        });
        t.skipped.push("b.webp".into());
        for name in ["c.heic", "d.heic", "e.heic"] {
            t.errors
                .push((name.into(), "chưa hỗ trợ định dạng HEIC.".into()));
        }
        assert_eq!(
            summarize(&t),
            "Đã chuyển 1/4 file sang WEBP. Bỏ qua b.webp (đã là WEBP). \
             Lỗi: c.heic — chưa hỗ trợ định dạng HEIC; d.heic — chưa hỗ trợ định dạng HEIC; \
             và 1 lỗi khác."
        );

        let mut all_skipped = Tally::new(ConvertTarget::Png);
        all_skipped.total = 2;
        all_skipped.skipped = vec!["a.png".into(), "b.png".into()];
        assert_eq!(
            summarize(&all_skipped),
            "Không có gì để chuyển: 2 file đã là PNG."
        );

        let mut merged = Tally::new(ConvertTarget::Pdf);
        merged.total = 5;
        merged.merged = Some(Merged {
            pages: 5,
            first: "Ảnh 1.png".into(),
            out: "Ảnh 1.pdf".into(),
        });
        assert_eq!(summarize(&merged), "Đã gộp 5 ảnh thành Ảnh 1.pdf.");
    }

    #[test]
    fn jfif_counts_as_image_to_convert_and_crash_report_is_readable() {
        // JFIF/JPE: giải mã như JPEG, đổi sang JPG không bị coi là "đã là JPG".
        for name in ["anh.jfif", "anh.JPE"] {
            assert_eq!(classify(Path::new(name)), Ok(Input::Image(None)));
        }
        assert_eq!(
            classify(Path::new("anh.jpeg")),
            Ok(Input::Image(Some(ConvertTarget::Jpg)))
        );
        let crashed = Report::crashed();
        assert!(crashed.summary.starts_with("Chuyển đổi dừng giữa chừng"));
        assert_eq!(crashed.errors.len(), 1);
    }

    #[test]
    fn natural_order_like_explorer() {
        let mut names = vec![
            "b.png",
            "Ảnh 10.png",
            "a10.png",
            "a2.png",
            "A1.png",
            "a02b.png",
            "Ảnh 9.png",
        ];
        insertion_sort(&mut names, |a, b| natural_cmp(a, b) == Ordering::Less);
        assert_eq!(
            names,
            [
                "A1.png",
                "a2.png",
                "a02b.png",
                "a10.png",
                "b.png",
                "Ảnh 9.png",
                "Ảnh 10.png"
            ]
        );
        let mut pages = vec!["10.png", "2.png", "1.png", "001.png", "20.png"];
        pages.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(pages, ["001.png", "1.png", "2.png", "10.png", "20.png"]);
        assert_eq!(natural_cmp("x", "x"), Ordering::Equal);
        assert_eq!(natural_cmp("trang 2", "trang 2b"), Ordering::Less);
        assert_eq!(
            natural_cmp("b.png", "A.png"),
            Ordering::Greater,
            "không phân biệt hoa thường"
        );
        // Số rất dài không bị tràn.
        assert_eq!(
            natural_cmp(
                "99999999999999999999999.png",
                "100000000000000000000000.png"
            ),
            Ordering::Less
        );
    }

    #[test]
    fn pdf_render_size_at_150_dpi() {
        // A4 = 595×842 pt = 793,3×1122,7 DIP.
        assert_eq!(render_size(793.33, 1122.67), (1240, 1754));
        // Trang rất lớn: cạnh dài giới hạn 6000 px, giữ tỉ lệ.
        assert_eq!(render_size(9600.0, 4800.0), (6000, 3000));
        assert_eq!(render_size(0.1, 0.1), (1, 1));
    }

    /// Tạo vài file mẫu để xem bằng mắt:
    /// `RADIAL_SAMPLES=thư-mục cargo test convert_samples -- --ignored`.
    #[test]
    #[ignore]
    fn convert_samples() {
        let Ok(dir) = std::env::var("RADIAL_SAMPLES") else {
            return;
        };
        let dir = PathBuf::from(dir);
        fs::create_dir_all(&dir).unwrap();
        // Logo tròn chuyển màu trên nền trong suốt.
        let logo = DynamicImage::ImageRgba8(RgbaImage::from_fn(320, 240, |x, y| {
            let (dx, dy) = (x as f32 - 160.0, y as f32 - 120.0);
            if dx * dx + dy * dy < 100.0 * 100.0 {
                Rgba([(x * 255 / 320) as u8, 90, (y * 255 / 240) as u8, 255])
            } else {
                Rgba([0, 0, 0, 0])
            }
        }));
        let logo = save(&dir, "logo.png", &logo);
        for to in [
            ConvertTarget::Jpg,
            ConvertTarget::Webp,
            ConvertTarget::Bmp,
            ConvertTarget::Ico,
        ] {
            println!("{}", run(std::slice::from_ref(&logo), to).summary);
        }
        let pages = vec![
            logo.clone(),
            save(&dir, "trang 2.png", &solid(300, 420)),
            save(&dir, "trang 10.png", &half_transparent(420, 300)),
        ];
        println!("{}", run(&pages, ConvertTarget::Pdf).summary);
    }
}
