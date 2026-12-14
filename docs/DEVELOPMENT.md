# Phát triển Radial Menu

Tài liệu cho người muốn build, sửa hoặc đóng góp mã nguồn. Hướng dẫn dùng app nằm trong [README](../README.md).

Radial Menu viết bằng Tauri v2: phần lõi (hook chuột, nhận cử chỉ, chạy lệnh, chụp nền) bằng Rust, giao diện (menu tròn và cửa sổ cài đặt) bằng TypeScript thuần, không framework, chạy trong WebView2.

## Cần cài trước

| Công cụ | Ghi chú |
| --- | --- |
| Rust stable, toolchain MSVC | `rustup default stable-x86_64-pc-windows-msvc`, cần Rust 1.90 trở lên |
| Visual Studio Build Tools | Workload "Desktop development with C++" |
| WebView2 | Có sẵn trên Windows 11 |
| Node.js 20.19 trở lên | Kèm npm |

## Chạy thử

Cách nhanh nhất: bấm đúp `build.cmd`. Script kiểm tra công cụ, cài gói, build bản debug rồi mở app; log nằm trong `logs\`.

Bộ cài để thử trên máy: bấm đúp `build-release.cmd`. Script build bản release, đóng gói `Radial Menu_<phiên bản>_x64-setup.exe` vào `src-tauri\target\release\bundle\nsis\` rồi mở thư mục đó. Lần đầu Tauri tự tải NSIS về. Bộ cài này không có chữ ký cập nhật; bản phát hành chính thức do GitHub Actions build (xem [Phát hành](#phát-hành)).

Hoặc chạy chế độ dev:

```powershell
cd RadialMenu
npm install
npm run tauri dev
```

Lần build đầu mất vài phút. Chạy từ terminal thường, **không** chạy bằng quyền Administrator: app thường không gửi được phím vào app chạy quyền Admin, và điều đó cần được thấy khi kiểm tra.

Chạy test (máy trạng thái cử chỉ, profile, cài đặt, sao lưu, làm mờ nền, tên phím):

```powershell
cd src-tauri
cargo test
```

Kiểm tra kiểu TypeScript và build giao diện:

```powershell
npx tsc --noEmit
npx vite build
```

Icon của app trong `src-tauri/icons` được sinh từ `src/shared/logo.svg`. Sửa logo xong thì chạy `node scripts/make-icons.cjs`.

## Cấu trúc

```text
src-tauri/src/
  main.rs        điểm vào
  lib.rs         khởi động Tauri, chuyển sự kiện cử chỉ, áp dụng cài đặt
  commands.rs    lệnh cho cửa sổ cài đặt và trang menu
  autostart.rs   chạy cùng Windows (khoá Run của người dùng)
  backup.rs      xuất/nhập bản sao lưu (có test)
  appicon.rs     icon thật của app dưới con trỏ, có bộ đệm (có test)
  tray.rs        icon khay hệ thống, mục "Cập nhật lên …" khi có bản mới
  updater.rs     tự cập nhật: hỏi latest.json trên GitHub Releases, tải, kiểm chữ ký, cài
  overlay.rs     cửa sổ menu: hiện tại điểm nhấn, ẩn sau animation đóng
  overlay/win.rs WS_EX_NOACTIVATE, SetWindowPos không kích hoạt, ẩn khỏi ảnh chụp
  profiles.rs    profile JSON: đọc, kiểm tra, lưu, xoá, khớp theo process, 5 bộ mặc định
  settings.rs    settings.json và chuyển đổi giữa các phiên bản cài đặt
  keys.rs        tên phím → mã phím ảo (có test)
  foreground.rs  app dưới con trỏ, quyền Admin, toàn màn hình
  probe.rs       tra app ngoài thread hook, hook chỉ chờ tối đa 25 ms
  actions.rs     chạy hành động trên thread riêng
  actions/win.rs SendInput, click, kích hoạt cửa sổ, ShellExecute
  convert.rs     chuyển đổi file: ảnh ↔ ảnh, ảnh → PDF (trình ghi PDF tự viết), tên không trùng, câu thông báo (có test)
  convert/win.rs đọc PDF bằng WinRT Windows.Data.Pdf, render từng trang
  backdrop.rs    làm mờ ảnh nền (có test); backdrop/win.rs chụp màn hình bằng GDI
  gesture.rs     máy trạng thái cử chỉ (thuần Rust, có test)
  hook.rs        API hook dùng chung, bản giả cho nền tảng khác
  hook/win.rs    WH_MOUSE_LL + WH_KEYBOARD_LL, phát lại right-click
src/menu/        menu tròn (TypeScript thuần + CSS transition)
src/settings/    cửa sổ cài đặt (TypeScript thuần, không framework)
  editor.ts      trang sửa profile: hình menu, thẻ Sửa góc / Thư viện lệnh
  library.ts     thư viện lệnh soạn sẵn, kéo thả bằng sự kiện con trỏ
  colorpicker.ts bộ chọn màu nhấn (ô màu, thanh sắc màu, mã HEX, ống hút)
  guide.ts       trang Hướng dẫn
  pages.ts       các trang chung: Cử chỉ, Giao diện, Nhật ký, Sao lưu
src/shared/      icon, logo (logo.svg), hình học menu, tên phím, kiểu dữ liệu dùng chung
scripts/make-icons.cjs        sinh icon app từ src/shared/logo.svg
scripts/release.cjs           chuẩn bị file phát hành (bộ cài, latest.json, ghi chú) trong GitHub Actions
src-tauri/installer-hooks.nsh bước thêm khi gỡ cài đặt (xoá mục chạy cùng Windows, trừ khi đang cập nhật)
src-tauri/tauri.release.conf.json  bật tạo chữ ký cập nhật, chỉ dùng khi phát hành
.github/workflows/ci.yml      kiểm tra mỗi lần đẩy code (Windows)
.github/workflows/release.yml build và tạo release khi đẩy tag v* hoặc chạy tay (Run workflow)
docs/releases/                ghi chú phát hành của từng bản
```

## Cách hook hoạt động

- Callback của hook chỉ cập nhật máy trạng thái rồi đẩy việc sang thread khác. Windows âm thầm gỡ hook nếu callback chạy quá lâu.
- Cú nhấn chuột phải bị giữ lại cho tới khi biết người dùng có kéo hay không. Nếu không kéo, app phát lại right-click tại đúng điểm nhấn, có gắn dấu riêng để hook bỏ qua.
- Sự kiện chuột do phần mềm khác phát ra (điều khiển từ xa, macro) được cho qua nguyên vẹn.
- Bấm nút chuột khác trong lúc giữ chuột phải sẽ trả nút phải lại cho Windows, để không phá thao tác bấm hai nút cùng lúc.
- Kéo ra xa quá khoảng cách tự đóng (tính từ điểm nhấn, nhân theo DPI) thì menu đóng và lần nhả không chạy gì. 250 ms đầu sau khi menu mở không tính, dựa trên thời điểm của chính sự kiện chuột, để cú vụt nhanh vẫn chọn được hướng.
- Menu con: khi menu mở, app báo cho hook góc nào có menu con (`hook::set_submenus`). Kéo qua mép đĩa ở góc đó thì máy trạng thái phát `Effect::Drill` và vòng lệnh đổi sang menu con ngay tại chỗ (cùng tâm, chọn theo góc như vòng chính). Nhả chuột ở góc đó thì vào chế độ bấm chọn (`Phase::Sticky`): di chuột đổi hướng, cú bấm nút bất kỳ chọn lệnh và bị nuốt (cả lần nhả), bấm hẳn ra ngoài menu thì đóng menu và cú bấm đi tiếp tới app, bỏ không quá 15 giây thì tự huỷ.

## Nền kính mờ

Lúc menu mở, app chụp vùng màn hình dưới đĩa menu bằng GDI, thu nhỏ còn khoảng 128 px, làm mờ (3 lần box blur ≈ `blur(20px)`) và tăng bão hoà 170% trong Rust, rồi vẽ lên canvas dưới lớp màu kính. Khi bật "Ẩn menu khỏi ảnh chụp màn hình", cửa sổ menu được đánh dấu `WDA_EXCLUDEFROMCAPTURE` nên việc chụp chạy song song sau khi menu đã hiện; tắt đi thì menu chụp được nhưng nền phải chụp trước lúc menu hiện.

## Cấu hình

Thư mục: `%APPDATA%\com.mrbeohp.radialmenu\`

```text
settings.json        cử chỉ, giao diện, chạy cùng Windows (sửa trong cửa sổ cài đặt)
profiles/
  browser.json       chrome, msedge, firefox, brave, opera, vivaldi
  code.json          Code, Cursor, Windsurf, VSCodium
  default.json       mọi app khác
  desktop.json       desktop (explorer.exe, lớp cửa sổ Progman/WorkerW)
  explorer.json      cửa sổ File Explorer
```

Mỗi góc trong profile:

```json
{ "dir": "SW", "label": "Mở lại tab", "icon": "undo",
  "action": { "type": "hotkey", "keys": ["Ctrl", "Shift", "T"] } }
```

| `type` | Trường | Ví dụ |
| --- | --- | --- |
| `hotkey` | `keys` | `["Alt", "Left"]`, `["Win", "Shift", "S"]`, `["F2"]` |
| `command` | `cmd`, `args`, `cwd` | `"cmd": "notepad.exe"`; hỗ trợ `%USERPROFILE%` |
| `url` | `url` | `"https://github.com"`, hoặc đường dẫn file/thư mục |
| `text` | `text` | `"Trân trọng,\nMrBeoHP"` |
| `sequence` | `steps` | danh sách các hành động trên, chạy lần lượt |
| `wait` | `ms` | chỉ dùng trong `sequence`, tối đa 5000 |
| `settings` | (không có) | mở cửa sổ cài đặt; không dùng trong `sequence` |
| `copyPaste` | (không có) | lượt Sao chép gửi Ctrl+C (có `clickFirst` thì click trước, trừ khi đang chọn sẵn từ 2 file trong cửa sổ đang dùng), lượt sau gửi Ctrl+V (không click) rồi về Sao chép. Chỉ sang lượt Dán khi số thứ tự clipboard (`GetClipboardSequenceNumber`) đổi sau Ctrl+C, nên sao chép vào chỗ trống không làm góc đổi lượt; lệnh chạy đúng lượt menu vừa hiện (`Job.paste`). Lượt nằm trong bộ nhớ (`actions::PASTE_NEXT`), mở lại app thì về Sao chép; clipboard trống thì luôn là Sao chép. Menu tự hiện "Sao chép"/"Dán" và icon theo lượt (`ring_view`). Không dùng trong `sequence` |
| `openWith` | `app` (bỏ trống = hộp thoại Open with) | mở file đang chọn trong File Explorer/Desktop; đọc vùng chọn qua `IShellWindows` → `IFolderView`; không dùng trong `sequence` |
| `convert` | `to`: `png`, `jpg`, `webp`, `bmp`, `ico` hoặc `pdf` | `{ "type": "convert", "to": "jpg" }`; chuyển file đang chọn trong File Explorer/Desktop (cùng cách đọc vùng chọn như `openWith`), xem [Chuyển đổi file](#chuyển-đổi-file); không dùng trong `sequence`, dùng được trong `submenu` |
| `submenu` | `slots` | danh sách góc như của profile, không lồng thêm `submenu`; không dùng trong `sequence` |

Tuỳ chọn thêm cho mỗi góc:

- `"clickFirst": true`: click vào điểm nhấn trước khi chạy, để chọn đúng thứ dưới con trỏ.
- `"when": "clipboard"`: góc chỉ bật khi clipboard có dữ liệu (`"always"` để luôn bật). Không ghi thì góc gửi Ctrl+V hoặc Shift+Insert tự hiểu là `"clipboard"`.

Profile khớp theo `"match": { "process": [...], "class": [...] }`. Khi nhiều profile cùng khớp, profile có nhiều điều kiện hơn thắng, nên Desktop (process + lớp cửa sổ) thắng Explorer (chỉ process). Trong `cmd`, `args`, `cwd`, `url` có thể dùng biến môi trường và `%DESKTOP%`, `%DOCUMENTS%`, `%DOWNLOADS%`.

Bản mới có thêm profile mặc định nào thì app tự ghi file đó vào thư mục, không đụng tới file bạn đã sửa. Sửa tay xong thì bấm "Nạp lại" trong trang Sao lưu & khôi phục hoặc ở khay hệ thống.

## Chuyển đổi file

Lệnh `convert` lấy danh sách file đang chọn trên thread `radial-actions` (cần COM với Explorer, giống `openWith`), rồi giao việc chuyển cho thread `radial-convert` (chạy lần lượt từng lần chuyển, có COM MTA cho WinRT), vì PDF nhiều trang có thể mất vài giây và thread `radial-actions` chạy tuần tự mọi lệnh của menu. Thư mục được chọn bị bỏ qua; loại đầu vào (và việc bỏ qua file đã đúng định dạng) nhận theo phần mở rộng, không phân biệt hoa thường: png, jpg, jpeg, jfif, jpe, webp, bmp, gif (khung đầu), tif, tiff, ico, pdf. Còn nội dung ảnh thì giải mã theo phần đầu file, nên ảnh PNG đặt nhầm đuôi `.jpg` vẫn đọc được.

- Chọn nhiều file (`convert` và `openWith`, khi bật click trước): đọc vùng chọn trước; nếu đã chọn từ 2 file trở lên và cửa sổ dưới con trỏ đang là cửa sổ foreground (Desktop: Progman/WorkerW coi như một) thì dùng luôn vùng chọn, không click. Còn lại thì click chọn file dưới con trỏ rồi đọc lại, vì Desktop hay cửa sổ Explorer phía sau vẫn giữ vùng chọn cũ từ lâu. Không đọc được vùng chọn (không phải Explorer/Desktop) thì báo lỗi luôn, không click.
- Thứ tự gộp ảnh → PDF: trên Windows so tên file bằng `StrCmpLogicalW`, đúng như File Explorer xếp theo tên; nền tảng khác (và test) dùng `natural_cmp` thuần Rust.
- Bản release dùng `panic = "unwind"`: thread `radial-convert` chạy mỗi lần chuyển và phần báo kết quả trong `guarded` (`catch_unwind` + cờ thread-local), nên bộ giải mã ảnh gặp file hỏng mà panic chỉ làm dừng lần chuyển đó. Panic hook trong `lib.rs` vẫn tắt app ngay với mọi panic ngoài vùng đó, như khi còn dùng `abort`. Thứ tự file dùng sắp xếp chèn tự viết vì `sort_by` có thể panic khi hàm so sánh (`StrCmpLogicalW`) không bắc cầu.

| Đầu vào | `to` | Kết quả |
| --- | --- | --- |
| ảnh | `png`, `jpg`, `webp`, `bmp`, `ico` | `<tên>.<đuôi mới>` cạnh file gốc |
| ảnh đã đúng định dạng (`jpeg` → `jpg`) | cùng loại | bỏ qua, ghi chú "đã là JPG" |
| một hoặc nhiều ảnh | `pdf` | gộp thành một `<tên ảnh đầu>.pdf` cạnh ảnh đầu tiên (xếp theo tên file kiểu tự nhiên như File Explorer: `2.png` trước `10.png`); mỗi ảnh một trang, khổ trang = kích thước ảnh ở 96 DPI |
| pdf | `png`, `jpg`, `webp`, `bmp` | mỗi trang một ảnh ở 150 DPI (cạnh dài tối đa 6000 px); 1 trang → `<tên>.<đuôi>`, nhiều trang → thư mục `<tên>` chứa `<tên> - trang 01.<đuôi>`… |
| pdf | `ico` / `pdf` | lỗi "PDF không chuyển được sang ICO" / bỏ qua |

- Không bao giờ ghi đè: trùng tên thì thêm ` (1)`, ` (2)`… (cả với thư mục ảnh của PDF).
- Ảnh cần quá 512 MB bộ nhớ khi giải mã (mức mặc định của crate `image`) báo "ảnh quá lớn" trước khi cấp phát. Cạnh tối đa: WEBP 16384 px, JPG và trang PDF 65535 px.
- JPG chất lượng 90; JPG và BMP lót nền trắng. WEBP chỉ mã hoá lossless (giới hạn của crate `image`). ICO gồm các cỡ 16, 32, 48, 256, thu nhỏ giữ tỉ lệ và đệm trong suốt cho vuông.
- Ghi PDF bằng trình ghi tối giản viết tay (không thêm crate PDF): mỗi trang nhúng một ảnh JPEG (`DCTDecode`). Đọc PDF bằng WinRT `Windows.Data.Pdf` có sẵn trong Windows 10/11.
- Xong một lần chạy, app hiện một thông báo Windows (`tauri-plugin-notification`), ví dụ "Đã chuyển 3 file sang JPG." hoặc "Đã chuyển 2/3 file sang PNG. Lỗi: a.heic — chưa hỗ trợ định dạng HEIC.". Mỗi lỗi cũng ghi vào Nhật ký. Chưa chọn file nào thì chỉ ghi Nhật ký, không có thông báo.

## Phát hành

Bản phát hành do GitHub Actions build (`.github/workflows/release.yml`), có chữ ký cho tính năng tự cập nhật:

1. Nâng phiên bản ở `package.json`, `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` (và chạy `cargo check` để cập nhật `Cargo.lock`).
2. Viết ghi chú ở `docs/releases/vX.Y.Z.md`. Ghi chú này hiện trên trang release và trong hộp thoại cập nhật của app (bỏ ảnh).
3. Đẩy code lên `main`, rồi `git tag vX.Y.Z && git push origin vX.Y.Z`. Không đẩy tag được thì vào tab **Actions › Phát hành › Run workflow**, chọn nhánh `main`, nhập `vX.Y.Z`: workflow build từ `main` và tự tạo tag khi đăng release.

Workflow chạy test, build bộ cài với `--config src-tauri/tauri.release.conf.json` để tạo file chữ ký `.sig`, rồi `scripts/release.cjs` chuẩn bị `RadialMenu_X.Y.Z_x64-setup.exe`, `latest.json` và ghi chú (kèm SHA-256) cho `gh release create`.

App đã cài hỏi `https://github.com/wwwxadieu/RadialMenu/releases/latest/download/latest.json`, so phiên bản, tải bộ cài và chỉ cài khi chữ ký khớp khoá công khai trong `tauri.conf.json` (`plugins.updater.pubkey`). Khoá bí mật nằm trong secret `TAURI_SIGNING_PRIVATE_KEY` của repo; mất khoá thì các bản đã cài không nhận được cập nhật nữa.

## Kiểm tra thủ công trước khi phát hành

1. Mở app: cửa sổ cài đặt hiện ra; sửa tên một góc, bấm Lưu, menu đổi theo ngay.
2. Thêm ứng dụng Notepad từ danh sách app đang mở, đặt Ctrl+S cho một góc, lưu, thử trong Notepad.
3. Xoá tên một góc rồi Lưu: thanh lưu báo lỗi đúng góc, bản xem trước nhảy tới góc đó.
4. Giao diện: đổi sang tông Sáng, màu cam và kích thước 120%, menu tròn đổi theo ở lần mở sau.
5. Clipboard trống (vừa khởi động máy, hoặc Win+V › Xoá tất cả): một góc Dán (Ctrl+V) đặt trong bộ nào đó mờ, không chạy; copy một file thì sáng lại. Góc Sao chép / Dán thì không mờ mà hiện Sao chép.
6. Giữa menu hiện icon thật của Notepad, Chrome…; trên Desktop vẫn là icon màn hình.
7. Mở menu rồi kéo vụt ra xa: menu đóng, nhả chuột không chạy gì. Nhấn, vụt, nhả thật nhanh vẫn chọn được góc.
8. Bật Chạy cùng Windows (ở bản cài đặt), đăng xuất rồi vào lại: app nằm dưới khay, không mở cửa sổ.
9. Xuất bản sao lưu, khôi phục profile mặc định, nhập lại bản sao lưu: các thay đổi quay về.
10. Cài bằng `-setup.exe`: hỏi quyền Admin, cài vào Program Files, có trong Start menu; gỡ cài đặt sạch.
11. Menu con: đặt một góc là Menu con có 3 lệnh. Kéo qua mép ở góc đó: vòng lệnh đổi sang menu con, kéo tiếp rồi nhả là chạy. Nhả ở góc đó: menu con chờ bấm, bấm trái vào một lệnh là chạy, bấm ra ngoài thì đóng và cú bấm vẫn tới app bên dưới.
12. Cập nhật: cài bản cũ hơn từ trang Releases, mở cài đặt, bấm "Kiểm tra bản mới" rồi "Cập nhật ngay": hỏi quyền Admin, cài xong app tự mở lại, "Chạy cùng Windows" vẫn giữ.
13. Chuyển đổi: kéo menu con "Chuyển đổi" từ Thư viện lệnh vào bộ File Explorer rồi Lưu. Chuẩn bị một thư mục có vài ảnh PNG (một ảnh có nền trong suốt), một PDF nhiều trang và một file `.heic` hoặc `.docx`.
    - PNG → JPG: kéo menu trên ảnh PNG, chọn Sang JPG. Có `<tên>.jpg` cạnh file gốc, chỗ trong suốt thành nền trắng, có thông báo "Đã chuyển `<tên>.png` sang JPG.". Làm lại lần nữa: file mới là `<tên> (1).jpg`, file cũ không bị ghi đè. Chuyển một file `.jpeg` sang JPG: được bỏ qua, ghi chú "đã là JPG".
    - Ảnh → PDF gộp: chọn 3 ảnh tên `2.png`, `10.png`, `1.png`, kéo menu trên một trong 3 ảnh, chọn Ảnh → PDF. Có một file `1.pdf`, 3 trang theo thứ tự 1, 2, 10 (như File Explorer), mỗi trang vừa khít ảnh; thông báo "Đã gộp 3 ảnh thành 1.pdf.".
    - Chọn lại file dưới con trỏ: chọn sẵn đúng 1 ảnh A, kéo menu trên ảnh B khác, chọn Sang JPG: B được chuyển (cú click chọn lại B). Chọn sẵn 2 ảnh rồi kéo menu trên ảnh thứ ba: chuyển 2 ảnh đã chọn, vùng chọn không đổi. Mở bằng cũng vậy.
    - PDF nhiều trang → ảnh: dùng "PDF → ảnh PNG" trên file PDF. Có thư mục cùng tên chứa `<tên> - trang 01.png`, `… - trang 02.png`…, ảnh nét (150 DPI). PDF 1 trang thì ra thẳng `<tên>.png` cạnh file. Trong lúc chuyển PDF dài, menu vẫn mở và chạy lệnh khác bình thường.
    - File không hỗ trợ: chọn cùng lúc một ảnh PNG và file `.heic` (hoặc `.docx`), chọn Sang PNG/JPG. Ảnh vẫn được chuyển, thông báo có dạng "Đã chuyển 1/2 file sang JPG. Lỗi: … — chưa hỗ trợ định dạng HEIC.", Nhật ký có dòng lỗi. Chọn một thư mục: bị bỏ qua. Không chọn gì (kéo menu ở chỗ trống trong thư mục): chỉ có lỗi "chưa chọn file nào…" trong Nhật ký, không có thông báo. PDF → ICO báo lỗi "PDF không chuyển được sang ICO".
14. Sao chép / Dán (bộ File Explorer mặc định, góc Tây):
    - Kéo menu trên một file, góc Tây ghi Sao chép: chọn, file được chép. Mở menu ở thư mục khác: góc Tây ghi Dán (icon dán, giữa menu ghi Ctrl+V); chọn, file được dán. Mở lại: góc Tây về Sao chép.
    - Chọn sẵn 3 file rồi kéo menu trên một file trong số đó, chọn Sao chép: dán ra đủ 3 file.
    - Đang ở lượt Dán thì xoá clipboard (Win+V › Xoá tất cả): góc Tây về Sao chép.
    - Nâng cấp từ 0.4.0: explorer.json và desktop.json chưa sửa hai góc Sao chép/Dán thì được gộp, góc Đông trống; đã sửa một trong hai góc thì giữ nguyên.
