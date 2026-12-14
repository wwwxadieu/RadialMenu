//! Chạy hành động của một góc menu, trên một thread riêng để không chặn app.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use crate::convert::{self, Report};
use crate::profiles::{Action, ConvertTarget, COPY_KEYS, PASTE_KEYS};

/// Nghỉ giữa các bước của một chuỗi để app kịp phản ứng.
const STEP_GAP: Duration = Duration::from_millis(40);
const MAX_WAIT_MS: u64 = 5_000;

#[derive(Debug, Clone)]
pub struct Job {
    pub label: String,
    pub action: Action,
    /// Click chuột trái tại `origin` trước khi chạy (chọn thứ dưới con trỏ).
    pub click_first: bool,
    /// Góc Sao chép / Dán: menu vừa hiện lượt Dán.
    pub paste: bool,
    /// Điểm nhấn chuột phải, toạ độ màn hình vật lý.
    pub origin: (i32, i32),
    /// Cửa sổ gốc dưới điểm nhấn: được kích hoạt trước khi gửi phím.
    pub target: Option<isize>,
}

pub struct Outcome {
    pub label: String,
    pub result: Result<(), String>,
}

/// Kết quả một lần Chuyển đổi. Việc chuyển chạy nền nên báo về sau, tách khỏi `Outcome`.
pub struct Converted {
    pub label: String,
    pub report: Report,
}

const CONVERT_THREAD: &str = "radial-convert";

thread_local! {
    /// Đang chạy trong `guarded`: panic ở đây được bắt lại, panic hook không tắt app.
    static GUARDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Panic vừa xảy ra có nằm trong `guarded` (sẽ được bắt lại) không.
pub fn panic_is_caught() -> bool {
    GUARDED.with(std::cell::Cell::get)
}

/// Chạy `f`, bắt panic nếu có. Chỉ dùng trên thread chuyển đổi: panic ở mọi chỗ khác
/// vẫn tắt app ngay.
fn guarded<T>(f: impl FnOnce() -> T) -> std::thread::Result<T> {
    GUARDED.with(|g| g.set(true));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    GUARDED.with(|g| g.set(false));
    result
}

/// Việc giao cho thread chuyển đổi: file đã lấy sẵn từ Explorer.
struct ConvertJob {
    label: String,
    files: Vec<String>,
    to: ConvertTarget,
}

pub struct Executor {
    tx: Sender<Job>,
}

impl Executor {
    /// `report` nhận kết quả từng lệnh; `converted` nhận kết quả các lần Chuyển đổi
    /// (chạy trên thread riêng vì PDF nhiều trang có thể mất vài giây).
    pub fn start(
        report: impl Fn(Outcome) + Send + 'static,
        converted: impl Fn(Converted) + Send + 'static,
    ) -> Self {
        let (convert_tx, convert_rx) = mpsc::channel::<ConvertJob>();
        std::thread::Builder::new()
            .name(CONVERT_THREAD.into())
            .spawn(move || {
                convert::init_thread();
                for job in convert_rx {
                    // Bộ giải mã ảnh bên thứ ba chạy trên file bất kỳ: lỡ panic với một file
                    // hỏng thì chỉ hỏng lần chuyển này, app vẫn chạy (xem `install_panic_hook` trong lib.rs).
                    let ConvertJob { label, files, to } = job;
                    let report =
                        guarded(|| convert::run(&files, to)).unwrap_or_else(|_| Report::crashed());
                    // Báo kết quả (Nhật ký, thông báo) cũng không được làm chết thread này.
                    let _ = guarded(|| converted(Converted { label, report }));
                }
            })
            .expect("không tạo được thread radial-convert");

        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("radial-actions".into())
            .spawn(move || {
                platform::init_thread();
                for job in rx {
                    let result = execute(&job, &convert_tx);
                    report(Outcome {
                        label: job.label,
                        result,
                    });
                }
            })
            .expect("không tạo được thread radial-actions");
        Self { tx }
    }

    pub fn run(&self, job: Job) {
        let _ = self.tx.send(job);
    }
}

fn execute(job: &Job, convert: &Sender<ConvertJob>) -> Result<(), String> {
    match &job.action {
        // Lệnh làm việc với file đang chọn tự quyết định có click hay không.
        Action::OpenWith { app } => {
            let files = selected_files(job)?;
            open_with(job.target, app.as_deref(), &files)
        }
        Action::Convert { to } => {
            // Lấy danh sách file ở đây (cần COM với Explorer), chuyển ở thread riêng.
            let files = selected_files(job)?;
            convert
                .send(ConvertJob {
                    label: job.label.clone(),
                    files,
                    to: *to,
                })
                .map_err(|_| "thread chuyển đổi đã dừng".to_string())
        }
        Action::CopyPaste => copy_paste(job),
        _ => {
            if job.click_first {
                // Click cũng kích hoạt cửa sổ, nên không cần bước kích hoạt riêng.
                platform::click_at(job.origin.0, job.origin.1);
            } else if job.action.needs_focus() {
                if let Some(hwnd) = job.target {
                    platform::activate(hwnd);
                }
            }
            perform(&job.action)
        }
    }
}

/// Góc Sao chép / Dán: `true` = lượt sau là Dán. Chỉ đổi khi lệnh chạy được; mở lại app
/// thì về Sao chép.
static PASTE_NEXT: AtomicBool = AtomicBool::new(false);

/// Góc Sao chép / Dán đang ở lượt Dán không. Clipboard trống thì không có gì để dán,
/// góc đó làm lại việc Sao chép.
pub fn copy_paste_pasting(clipboard: bool) -> bool {
    clipboard && PASTE_NEXT.load(Ordering::Relaxed)
}

/// Chạy góc Sao chép / Dán theo lượt rồi đổi lượt.
fn copy_paste(job: &Job) -> Result<(), String> {
    // Làm đúng lượt menu vừa hiện cho người dùng thấy.
    let pasting = job.paste;
    let before = crate::foreground::clipboard_sequence();
    if pasting {
        // Dán vào chỗ đang mở: không click (click lên file chỉ làm đổi vùng chọn).
        if let Some(hwnd) = job.target {
            platform::activate(hwnd);
        }
    } else if job.click_first && !keeps_selection(job) {
        platform::click_at(job.origin.0, job.origin.1);
    } else if let Some(hwnd) = job.target {
        platform::activate(hwnd);
    }
    let keys = if pasting { PASTE_KEYS } else { COPY_KEYS };
    perform(&Action::Hotkey {
        keys: keys.map(String::from).to_vec(),
    })?;
    if pasting {
        PASTE_NEXT.store(false, Ordering::Relaxed);
    } else {
        // Chỉ thành lượt Dán khi Ctrl+C thật sự chép được gì (bấm vào chỗ trống thì không).
        std::thread::sleep(Duration::from_millis(150));
        if crate::foreground::clipboard_sequence() != before {
            PASTE_NEXT.store(true, Ordering::Relaxed);
        }
    }
    Ok(())
}

/// Đang chọn sẵn nhiều file trong cửa sổ Explorer người dùng đang dùng: giữ nguyên vùng
/// chọn, không click (click sẽ chỉ chọn lại một file). Xem `pick_files`.
fn keeps_selection(job: &Job) -> bool {
    platform::is_foreground(job.target)
        && platform::selected_files(job.target).is_ok_and(|f| f.len() >= KEEP_SELECTION)
}

/// Đã chọn sẵn từ chừng này file trở lên thì không click nữa.
const KEEP_SELECTION: usize = 2;

/// File đang chọn trong cửa sổ File Explorer `job.target` (hoặc trên Desktop).
fn selected_files(job: &Job) -> Result<Vec<String>, String> {
    pick_files(
        job.click_first,
        platform::is_foreground(job.target),
        || platform::selected_files(job.target),
        || {
            platform::click_at(job.origin.0, job.origin.1);
            // Chờ Explorer chọn xong file vừa được click.
            std::thread::sleep(Duration::from_millis(120));
        },
    )
}

/// Lấy danh sách file đang chọn bằng `read`, click (`click`) trước nếu cần.
///
/// Click trái lên một file làm Explorer bỏ hết lựa chọn cũ và chỉ chọn file đó, nên nếu
/// người dùng đã chọn sẵn nhiều file (để gộp ảnh → PDF, chuyển cả loạt, mở nhiều file)
/// thì click sẽ làm mất chúng. Vì vậy đọc lựa chọn trước: có từ 2 file trở lên thì dùng
/// luôn, không click. Chưa chọn gì hoặc chỉ 1 file (có thể không phải file dưới con trỏ)
/// thì click để chọn file dưới con trỏ rồi đọc lại.
///
/// `fresh`: cửa sổ dưới con trỏ đang là cửa sổ người dùng làm việc. Desktop hay cửa sổ
/// Explorer nằm phía sau vẫn giữ vùng chọn cũ từ lâu; khi đó luôn click để lấy đúng file
/// dưới con trỏ. Không đọc được (không phải Explorer/Desktop) thì báo lỗi luôn, không click
/// để khỏi bấm nhầm vào thứ khác (ví dụ một đường link trong trình duyệt).
fn pick_files(
    click_first: bool,
    fresh: bool,
    mut read: impl FnMut() -> Result<Vec<String>, String>,
    click: impl FnOnce(),
) -> Result<Vec<String>, String> {
    if click_first {
        let files = read()?;
        if fresh && files.len() >= KEEP_SELECTION {
            return Ok(files);
        }
        click();
    }
    let files = read()?;
    if files.is_empty() {
        return Err("chưa chọn file nào trong File Explorer hoặc trên Desktop".into());
    }
    Ok(files)
}

/// Mở các file đã chọn bằng `app`, hoặc hiện hộp thoại chọn app cho file đầu tiên.
fn open_with(target: Option<isize>, app: Option<&str>, files: &[String]) -> Result<(), String> {
    match app {
        Some(app) => platform::launch_with(&expand_env(app.trim()), files),
        None => platform::open_with_dialog(target, &files[0]),
    }
}

fn perform(action: &Action) -> Result<(), String> {
    match action {
        Action::Hotkey { keys } => {
            let parsed = crate::keys::parse_chord(keys)?;
            platform::send_keys(&parsed)
        }
        Action::Text { text } => platform::type_text(text),
        Action::Url { url } => platform::open(&expand_env(url)),
        Action::Command { cmd, args, cwd } => {
            let program = expand_env(cmd);
            let mut command = Command::new(&program);
            command.args(args.iter().map(|a| expand_env(a)));
            if let Some(dir) = cwd {
                command.current_dir(expand_env(dir));
            }
            command
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("không chạy được {program}: {e}"))
        }
        Action::Sequence { steps } => {
            for (i, step) in steps.iter().enumerate() {
                if i > 0 {
                    std::thread::sleep(STEP_GAP);
                }
                perform(step)?;
            }
            Ok(())
        }
        // Mở cài đặt và menu con do app xử lý, không phải hành động gửi vào app khác.
        Action::Settings | Action::Submenu { .. } => Ok(()),
        // Cần cửa sổ đích, xử lý ở `execute`; tới được đây (trong chuỗi bước) thì bỏ qua.
        // Lệnh có trạng thái hay làm việc với file: không dùng trong chuỗi bước (bị chặn khi lưu).
        Action::OpenWith { .. } | Action::Convert { .. } | Action::CopyPaste => Ok(()),
        Action::Wait { ms } => {
            std::thread::sleep(Duration::from_millis((*ms).min(MAX_WAIT_MS)));
            Ok(())
        }
    }
}

/// Giá trị của `%TÊN%`: biến môi trường, hoặc thư mục đặc biệt của Windows
/// (`%DESKTOP%`, `%DOCUMENTS%`, `%DOWNLOADS%`, đúng cả khi đã chuyển sang OneDrive).
fn lookup(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .or_else(|| platform::known_folder(name))
}

/// Đưa một cửa sổ lên trước, kể cả khi app khác đang active.
#[cfg(windows)]
pub fn activate_window(hwnd: isize) {
    platform::activate(hwnd);
}

/// Đường dẫn thật của `DESKTOP`, `DOCUMENTS` hoặc `DOWNLOADS`.
pub fn known_folder(name: &str) -> Option<String> {
    platform::known_folder(name)
}

/// Thay `%TÊN%` bằng giá trị của nó; tên không tồn tại thì giữ nguyên.
pub fn expand_env(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match lookup(name) {
                    Some(value) => out.push_str(&value),
                    None => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as platform;

#[cfg(not(windows))]
mod platform {
    use crate::keys::Key;

    const UNSUPPORTED: &str = "chỉ chạy được trên Windows";

    pub fn init_thread() {}
    pub fn activate(_hwnd: isize) {}
    pub fn click_at(_x: i32, _y: i32) {}
    pub fn send_keys(_keys: &[Key]) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn type_text(_text: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn open(_target: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn known_folder(_name: &str) -> Option<String> {
        None
    }
    pub fn selected_files(_target: Option<isize>) -> Result<Vec<String>, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn is_foreground(_target: Option<isize>) -> bool {
        false
    }
    pub fn launch_with(_app: &str, _files: &[String]) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn open_with_dialog(_owner: Option<isize>, _file: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_multi_selection_instead_of_clicking() {
        let list =
            |names: &[&str]| -> Vec<String> { names.iter().map(|s| s.to_string()).collect() };
        let clicked = std::cell::Cell::new(false);
        let click = || clicked.set(true);

        // Đã chọn 3 file: dùng luôn, không click.
        let three = list(&["a.png", "b.png", "c.png"]);
        let got = pick_files(true, true, || Ok(three.clone()), click).unwrap();
        assert_eq!((got, clicked.get()), (three.clone(), false));

        // Vùng chọn cũ ở cửa sổ phía sau (Desktop đã chọn từ lâu): click lấy file dưới con trỏ.
        let mut reads = vec![three, list(&["report.pdf"])].into_iter();
        let got = pick_files(true, false, || Ok(reads.next().unwrap()), click).unwrap();
        assert_eq!((got, clicked.replace(false)), (list(&["report.pdf"]), true));

        // Chỉ 1 file (hoặc chưa chọn gì): click rồi đọc lại.
        let mut reads = vec![list(&["d.png"]), list(&["c.png"])].into_iter();
        let got = pick_files(true, true, || Ok(reads.next().unwrap()), click).unwrap();
        assert_eq!((got, clicked.replace(false)), (list(&["c.png"]), true));
        let mut reads = vec![vec![], list(&["c.png"])].into_iter();
        assert!(pick_files(true, true, || Ok(reads.next().unwrap()), click).is_ok());
        assert!(clicked.replace(false));

        // Không đọc được (không phải Explorer): báo lỗi luôn, không click.
        let err = pick_files(true, true, || Err("không phải Explorer".to_string()), click);
        assert_eq!(err.unwrap_err(), "không phải Explorer");
        assert!(!clicked.get());

        // Không bật click trước: đọc một lần, không click.
        let got = pick_files(false, true, || Ok(list(&["x.pdf"])), click).unwrap();
        assert_eq!((got, clicked.get()), (list(&["x.pdf"]), false));
        let empty = pick_files(false, true, || Ok(Vec::new()), click).unwrap_err();
        assert!(empty.starts_with("chưa chọn file nào"));
    }

    #[test]
    fn env_expansion() {
        std::env::set_var("RADIAL_TEST_VAR", "abc");
        assert_eq!(expand_env("%RADIAL_TEST_VAR%\\x"), "abc\\x");
        assert_eq!(expand_env("100% chắc"), "100% chắc");
        assert_eq!(expand_env("%KHONG_CO_BIEN_NAY%"), "%KHONG_CO_BIEN_NAY%");
        assert_eq!(expand_env("a%%b"), "a%%b");
        assert_eq!(expand_env("không có gì"), "không có gì");
    }
}
