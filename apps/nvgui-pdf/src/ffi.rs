//! PDFium dinamik kitaplığı için en küçük elle yazılmış FFI katmanı.
//!
//! Bu crate içindeki tüm `unsafe` bloklar bu dosyada toplanır ve her blokta
//! gerekçe yorumu bulunur. İmzalar `target/pdfium/include/*.h` başlıklarından
//! doğrulanmıştır.

use std::ffi::{
    CString, OsStr, OsString, c_char, c_double, c_float, c_int, c_uint, c_ulong, c_ushort, c_void,
};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Mutex;

/// Hata kodları (`fpdfview.h`).
pub const FPDF_ERR_PASSWORD: c_ulong = 4;

/// Bitmap biçimleri (`fpdfview.h`).
pub const FPDF_BITMAP_BGRA: c_int = 4;

/// Çizim bayrakları (`fpdfview.h`).
/// `FPDF_LCD_TEXT` bilinçli olarak kapalıdır: gri kenar yumuşatma ölçekleme,
/// döndürme ve waypipe aktarımında tutarlıdır. `FPDF_ANNOT` etkileşimsiz notları çizer.
pub const FPDF_ANNOT: c_int = 0x01;
pub const FPDF_REVERSE_BYTE_ORDER: c_int = 0x10;

/// Eylem türleri (`fpdf_doc.h`).
pub const PDFACTION_GOTO: c_ulong = 1;
pub const PDFACTION_URI: c_ulong = 3;

/// PDFium opak işaretçi tipleri (`fpdfview.h`).
#[repr(C)]
pub struct FpdfDocumentT {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FpdfPageT {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FpdfBitmapT {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FpdfTextPageT {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FpdfSchHandleT {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FpdfPageLinkT {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FpdfBookmarkT {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FpdfDestT {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FpdfActionT {
    _private: [u8; 0],
}
#[repr(C)]
pub struct FpdfLinkT {
    _private: [u8; 0],
}

pub type FpdfDocument = *mut FpdfDocumentT;
pub type FpdfPage = *mut FpdfPageT;
pub type FpdfBitmap = *mut FpdfBitmapT;
pub type FpdfTextPage = *mut FpdfTextPageT;
pub type FpdfSchHandle = *mut FpdfSchHandleT;
pub type FpdfPageLink = *mut FpdfPageLinkT;
pub type FpdfBookmark = *mut FpdfBookmarkT;
pub type FpdfDest = *mut FpdfDestT;
pub type FpdfAction = *mut FpdfActionT;
pub type FpdfLink = *mut FpdfLinkT;
pub type FpdfBool = c_int;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FsSizeF {
    pub width: c_float,
    pub height: c_float,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FsRectF {
    pub left: c_float,
    pub top: c_float,
    pub right: c_float,
    pub bottom: c_float,
}

/// `FPDF_LIBRARY_CONFIG` (`fpdfview.h`). `version = 2` kullanılır.
#[repr(C)]
struct FpdfLibraryConfig {
    version: c_int,
    user_font_paths: *const *const c_char,
    isolate: *mut c_void,
    v8_embedder_slot: c_uint,
    platform: *mut c_void,
    renderer_type: c_int,
    font_library_type: c_int,
    brotli_enabled: FpdfBool,
    isolate_per_document: FpdfBool,
}

type FnInitLibraryWithConfig = unsafe extern "C" fn(*const FpdfLibraryConfig);
type FnLoadMemDocument64 =
    unsafe extern "C" fn(*const c_void, usize, *const c_char) -> FpdfDocument;
type FnCloseDocument = unsafe extern "C" fn(FpdfDocument);
type FnGetLastError = unsafe extern "C" fn() -> c_ulong;
type FnGetPageCount = unsafe extern "C" fn(FpdfDocument) -> c_int;
type FnGetPageSizeByIndexF = unsafe extern "C" fn(FpdfDocument, c_int, *mut FsSizeF) -> FpdfBool;
type FnLoadPage = unsafe extern "C" fn(FpdfDocument, c_int) -> FpdfPage;
type FnClosePage = unsafe extern "C" fn(FpdfPage);
type FnBitmapCreateEx = unsafe extern "C" fn(c_int, c_int, c_int, *mut c_void, c_int) -> FpdfBitmap;
type FnBitmapFillRect =
    unsafe extern "C" fn(FpdfBitmap, c_int, c_int, c_int, c_int, c_ulong) -> FpdfBool;
type FnBitmapDestroy = unsafe extern "C" fn(FpdfBitmap);
type FnRenderPageBitmap =
    unsafe extern "C" fn(FpdfBitmap, FpdfPage, c_int, c_int, c_int, c_int, c_int, c_int);
type FnDeviceToPage = unsafe extern "C" fn(
    FpdfPage,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    *mut c_double,
    *mut c_double,
) -> FpdfBool;
type FnPageToDevice = unsafe extern "C" fn(
    FpdfPage,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    c_double,
    c_double,
    *mut c_int,
    *mut c_int,
) -> FpdfBool;
type FnTextLoadPage = unsafe extern "C" fn(FpdfPage) -> FpdfTextPage;
type FnTextClosePage = unsafe extern "C" fn(FpdfTextPage);
type FnTextCountChars = unsafe extern "C" fn(FpdfTextPage) -> c_int;
type FnCharAt = unsafe extern "C" fn(FpdfTextPage, c_double, c_double, c_double, c_double) -> c_int;
type FnTextGetText = unsafe extern "C" fn(FpdfTextPage, c_int, c_int, *mut c_ushort) -> c_int;
type FnTextGetBoundedText = unsafe extern "C" fn(
    FpdfTextPage,
    c_double,
    c_double,
    c_double,
    c_double,
    *mut c_ushort,
    c_int,
) -> c_int;
type FnTextFindStart =
    unsafe extern "C" fn(FpdfTextPage, *const c_ushort, c_ulong, c_int) -> FpdfSchHandle;
type FnTextFindNext = unsafe extern "C" fn(FpdfSchHandle) -> FpdfBool;
type FnTextGetSchResultIndex = unsafe extern "C" fn(FpdfSchHandle) -> c_int;
type FnTextGetSchCount = unsafe extern "C" fn(FpdfSchHandle) -> c_int;
type FnTextFindClose = unsafe extern "C" fn(FpdfSchHandle);
type FnTextCountRects = unsafe extern "C" fn(FpdfTextPage, c_int, c_int) -> c_int;
type FnTextGetRect = unsafe extern "C" fn(
    FpdfTextPage,
    c_int,
    *mut c_double,
    *mut c_double,
    *mut c_double,
    *mut c_double,
) -> FpdfBool;
type FnLinkLoadWebLinks = unsafe extern "C" fn(FpdfTextPage) -> FpdfPageLink;
type FnLinkCountWebLinks = unsafe extern "C" fn(FpdfPageLink) -> c_int;
type FnLinkGetUrl = unsafe extern "C" fn(FpdfPageLink, c_int, *mut c_ushort, c_int) -> c_int;
type FnLinkGetTextRange =
    unsafe extern "C" fn(FpdfPageLink, c_int, *mut c_int, *mut c_int) -> FpdfBool;
type FnLinkCountRects = unsafe extern "C" fn(FpdfPageLink, c_int) -> c_int;
type FnLinkGetRect = unsafe extern "C" fn(
    FpdfPageLink,
    c_int,
    c_int,
    *mut c_double,
    *mut c_double,
    *mut c_double,
    *mut c_double,
) -> FpdfBool;
type FnLinkCloseWebLinks = unsafe extern "C" fn(FpdfPageLink);
type FnBookmarkGetFirstChild = unsafe extern "C" fn(FpdfDocument, FpdfBookmark) -> FpdfBookmark;
type FnBookmarkGetNextSibling = unsafe extern "C" fn(FpdfDocument, FpdfBookmark) -> FpdfBookmark;
type FnBookmarkGetTitle = unsafe extern "C" fn(FpdfBookmark, *mut c_void, c_ulong) -> c_ulong;
type FnBookmarkGetDest = unsafe extern "C" fn(FpdfDocument, FpdfBookmark) -> FpdfDest;
type FnBookmarkGetAction = unsafe extern "C" fn(FpdfBookmark) -> FpdfAction;
type FnDestGetDestPageIndex = unsafe extern "C" fn(FpdfDocument, FpdfDest) -> c_int;
type FnDestGetLocationInPage = unsafe extern "C" fn(
    FpdfDest,
    *mut FpdfBool,
    *mut FpdfBool,
    *mut FpdfBool,
    *mut c_float,
    *mut c_float,
    *mut c_float,
) -> FpdfBool;
type FnActionGetType = unsafe extern "C" fn(FpdfAction) -> c_ulong;
type FnActionGetDest = unsafe extern "C" fn(FpdfDocument, FpdfAction) -> FpdfDest;
type FnActionGetUriPath =
    unsafe extern "C" fn(FpdfDocument, FpdfAction, *mut c_void, c_ulong) -> c_ulong;
type FnLinkGetLinkAtPoint = unsafe extern "C" fn(FpdfPage, c_double, c_double) -> FpdfLink;
type FnLinkGetDest = unsafe extern "C" fn(FpdfDocument, FpdfLink) -> FpdfDest;
type FnLinkGetAction = unsafe extern "C" fn(FpdfLink) -> FpdfAction;
type FnLinkEnumerate = unsafe extern "C" fn(FpdfPage, *mut c_int, *mut FpdfLink) -> FpdfBool;
type FnLinkGetAnnotRect = unsafe extern "C" fn(FpdfLink, *mut FsRectF) -> FpdfBool;
type FnGetMetaText =
    unsafe extern "C" fn(FpdfDocument, *const c_char, *mut c_void, c_ulong) -> c_ulong;

pub struct PdfiumApi {
    // `_lib` ömür boyu sızdırılmış `'static` `PdfiumApi` içinde tutulur;
    // böylece fonksiyon işaretçileri süreç sonuna kadar geçerli kalır.
    _lib: libloading::Library,
    init_library_with_config: FnInitLibraryWithConfig,
    load_mem_document_64: FnLoadMemDocument64,
    close_document: FnCloseDocument,
    get_last_error: FnGetLastError,
    get_page_count: FnGetPageCount,
    get_page_size_by_index_f: FnGetPageSizeByIndexF,
    load_page: FnLoadPage,
    close_page: FnClosePage,
    bitmap_create_ex: FnBitmapCreateEx,
    bitmap_fill_rect: FnBitmapFillRect,
    bitmap_destroy: FnBitmapDestroy,
    render_page_bitmap: FnRenderPageBitmap,
    device_to_page: FnDeviceToPage,
    page_to_device: FnPageToDevice,
    text_load_page: FnTextLoadPage,
    text_close_page: FnTextClosePage,
    text_count_chars: FnTextCountChars,
    char_at: FnCharAt,
    text_get_text: FnTextGetText,
    text_get_bounded_text: FnTextGetBoundedText,
    text_find_start: FnTextFindStart,
    text_find_next: FnTextFindNext,
    text_get_sch_result_index: FnTextGetSchResultIndex,
    text_get_sch_count: FnTextGetSchCount,
    text_find_close: FnTextFindClose,
    text_count_rects: FnTextCountRects,
    text_get_rect: FnTextGetRect,
    link_load_web_links: FnLinkLoadWebLinks,
    link_count_web_links: FnLinkCountWebLinks,
    link_get_url: FnLinkGetUrl,
    link_get_text_range: FnLinkGetTextRange,
    link_count_rects: FnLinkCountRects,
    link_get_rect: FnLinkGetRect,
    link_close_web_links: FnLinkCloseWebLinks,
    bookmark_get_first_child: FnBookmarkGetFirstChild,
    bookmark_get_next_sibling: FnBookmarkGetNextSibling,
    bookmark_get_title: FnBookmarkGetTitle,
    bookmark_get_dest: FnBookmarkGetDest,
    bookmark_get_action: FnBookmarkGetAction,
    dest_get_dest_page_index: FnDestGetDestPageIndex,
    dest_get_location_in_page: FnDestGetLocationInPage,
    action_get_type: FnActionGetType,
    action_get_dest: FnActionGetDest,
    action_get_uri_path: FnActionGetUriPath,
    link_get_link_at_point: FnLinkGetLinkAtPoint,
    link_get_dest: FnLinkGetDest,
    link_get_action: FnLinkGetAction,
    link_enumerate: FnLinkEnumerate,
    link_get_annot_rect: FnLinkGetAnnotRect,
    get_meta_text: FnGetMetaText,
}

// GEREKÇE: PDFium nesneleri tek iş parçacığında kullanılır; ancak sembol tablosu
// salt okunurdur ve başlatma `Mutex` ile tek seferlik yapılır.
unsafe impl Sync for PdfiumApi {}
unsafe impl Send for PdfiumApi {}

fn load_sym<T: Copy>(lib: &libloading::Library, name: &[u8]) -> Result<T, String> {
    // GEREKÇE: `name` `target/pdfium/include/*.h` başlıklarından doğrulanmış C ABI
    // sembolüdür; `T` ilgili `extern "C" fn` imzasıyla birebir eşleşir ve `lib`
    // çağrılar boyunca canlı kalır.
    let sym: libloading::Symbol<'_, T> = unsafe { lib.get(name) }.map_err(|e| {
        let label = String::from_utf8_lossy(name);
        format!(
            "PDFium sembolü bulunamadı ({}): {e}",
            label.trim_end_matches('\0')
        )
    })?;
    Ok(*sym)
}

/// Kitaplık arama sırası:
/// 1. `$NVGUI_PDFIUM_LIB`
/// 2. `<ikilinin dizini>/../lib/libpdfium.so`
/// 3. `libpdfium.so` (`dlopen` arama yolu)
pub fn search_candidates_from(env_val: Option<&OsStr>, exe_path: Option<&Path>) -> Vec<OsString> {
    let mut list = Vec::with_capacity(3);
    if let Some(val) = env_val
        && !val.is_empty()
    {
        list.push(val.to_os_string());
    }
    if let Some(exe) = exe_path
        && let Some(dir) = exe.parent()
    {
        let mut candidate = PathBuf::from(dir);
        candidate.push("..");
        candidate.push("lib");
        candidate.push("libpdfium.so");
        list.push(candidate.into_os_string());
    }
    list.push(OsString::from("libpdfium.so"));
    list
}

fn load_api_from(candidates: &[OsString]) -> Result<&'static PdfiumApi, String> {
    let mut attempts = Vec::new();
    for candidate in candidates {
        // GEREKÇE: Kullanıcı/dağıtım tarafından belirtilen paylaşılan kitaplık dinamik
        // olarak yüklenir; hata dönerse süreç çökmez, sonraki aday denenir.
        let lib = match unsafe { libloading::Library::new(candidate) } {
            Ok(l) => l,
            Err(e) => {
                attempts.push(format!("{}: {e}", Path::new(candidate).display()));
                continue;
            }
        };
        let api = PdfiumApi {
            init_library_with_config: load_sym(&lib, b"FPDF_InitLibraryWithConfig\0")?,
            load_mem_document_64: load_sym(&lib, b"FPDF_LoadMemDocument64\0")?,
            close_document: load_sym(&lib, b"FPDF_CloseDocument\0")?,
            get_last_error: load_sym(&lib, b"FPDF_GetLastError\0")?,
            get_page_count: load_sym(&lib, b"FPDF_GetPageCount\0")?,
            get_page_size_by_index_f: load_sym(&lib, b"FPDF_GetPageSizeByIndexF\0")?,
            load_page: load_sym(&lib, b"FPDF_LoadPage\0")?,
            close_page: load_sym(&lib, b"FPDF_ClosePage\0")?,
            bitmap_create_ex: load_sym(&lib, b"FPDFBitmap_CreateEx\0")?,
            bitmap_fill_rect: load_sym(&lib, b"FPDFBitmap_FillRect\0")?,
            bitmap_destroy: load_sym(&lib, b"FPDFBitmap_Destroy\0")?,
            render_page_bitmap: load_sym(&lib, b"FPDF_RenderPageBitmap\0")?,
            device_to_page: load_sym(&lib, b"FPDF_DeviceToPage\0")?,
            page_to_device: load_sym(&lib, b"FPDF_PageToDevice\0")?,
            text_load_page: load_sym(&lib, b"FPDFText_LoadPage\0")?,
            text_close_page: load_sym(&lib, b"FPDFText_ClosePage\0")?,
            text_count_chars: load_sym(&lib, b"FPDFText_CountChars\0")?,
            char_at: load_sym(&lib, b"FPDFText_GetCharIndexAtPos\0")?,
            text_get_text: load_sym(&lib, b"FPDFText_GetText\0")?,
            text_get_bounded_text: load_sym(&lib, b"FPDFText_GetBoundedText\0")?,
            text_find_start: load_sym(&lib, b"FPDFText_FindStart\0")?,
            text_find_next: load_sym(&lib, b"FPDFText_FindNext\0")?,
            text_get_sch_result_index: load_sym(&lib, b"FPDFText_GetSchResultIndex\0")?,
            text_get_sch_count: load_sym(&lib, b"FPDFText_GetSchCount\0")?,
            text_find_close: load_sym(&lib, b"FPDFText_FindClose\0")?,
            text_count_rects: load_sym(&lib, b"FPDFText_CountRects\0")?,
            text_get_rect: load_sym(&lib, b"FPDFText_GetRect\0")?,
            link_load_web_links: load_sym(&lib, b"FPDFLink_LoadWebLinks\0")?,
            link_count_web_links: load_sym(&lib, b"FPDFLink_CountWebLinks\0")?,
            link_get_url: load_sym(&lib, b"FPDFLink_GetURL\0")?,
            link_get_text_range: load_sym(&lib, b"FPDFLink_GetTextRange\0")?,
            link_count_rects: load_sym(&lib, b"FPDFLink_CountRects\0")?,
            link_get_rect: load_sym(&lib, b"FPDFLink_GetRect\0")?,
            link_close_web_links: load_sym(&lib, b"FPDFLink_CloseWebLinks\0")?,
            bookmark_get_first_child: load_sym(&lib, b"FPDFBookmark_GetFirstChild\0")?,
            bookmark_get_next_sibling: load_sym(&lib, b"FPDFBookmark_GetNextSibling\0")?,
            bookmark_get_title: load_sym(&lib, b"FPDFBookmark_GetTitle\0")?,
            bookmark_get_dest: load_sym(&lib, b"FPDFBookmark_GetDest\0")?,
            bookmark_get_action: load_sym(&lib, b"FPDFBookmark_GetAction\0")?,
            dest_get_dest_page_index: load_sym(&lib, b"FPDFDest_GetDestPageIndex\0")?,
            dest_get_location_in_page: load_sym(&lib, b"FPDFDest_GetLocationInPage\0")?,
            action_get_type: load_sym(&lib, b"FPDFAction_GetType\0")?,
            action_get_dest: load_sym(&lib, b"FPDFAction_GetDest\0")?,
            action_get_uri_path: load_sym(&lib, b"FPDFAction_GetURIPath\0")?,
            link_get_link_at_point: load_sym(&lib, b"FPDFLink_GetLinkAtPoint\0")?,
            link_get_dest: load_sym(&lib, b"FPDFLink_GetDest\0")?,
            link_get_action: load_sym(&lib, b"FPDFLink_GetAction\0")?,
            link_enumerate: load_sym(&lib, b"FPDFLink_Enumerate\0")?,
            link_get_annot_rect: load_sym(&lib, b"FPDFLink_GetAnnotRect\0")?,
            get_meta_text: load_sym(&lib, b"FPDF_GetMetaText\0")?,
            _lib: lib,
        };
        let cfg = FpdfLibraryConfig {
            version: 2,
            user_font_paths: ptr::null(),
            isolate: ptr::null_mut(),
            v8_embedder_slot: 0,
            platform: ptr::null_mut(),
            renderer_type: 0,
            font_library_type: 0,
            brotli_enabled: 0,
            isolate_per_document: 0,
        };
        // GEREKÇE: PDFium küresel başlatması süreçte yalnızca bir kez, `PDFIUM_API`
        // kilidi altındayken `version = 2` yapılandırmasıyla çağrılır.
        unsafe { (api.init_library_with_config)(&cfg) };
        return Ok(Box::leak(Box::new(api)));
    }
    Err(format!(
        "PDFium kitaplığı (libpdfium.so) bulunamadı veya yüklenemedi. Denenen yollar: {}",
        attempts.join(" | ")
    ))
}

static PDFIUM_API: Mutex<Option<&'static PdfiumApi>> = Mutex::new(None);

/// `libpdfium.so`'yu yükler ve süreç boyunca tek kez başlatır.
pub fn global_api() -> Result<&'static PdfiumApi, String> {
    let mut guard = PDFIUM_API
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(api) = *guard {
        return Ok(api);
    }
    let env_val = std::env::var_os("NVGUI_PDFIUM_LIB");
    let exe_path = std::env::current_exe().ok();
    let candidates = search_candidates_from(env_val.as_deref(), exe_path.as_deref());
    let api = load_api_from(&candidates)?;
    *guard = Some(api);
    Ok(api)
}

/// Açıkça verilen yoldan `libpdfium.so`'yu yükler (entegrasyon testleri için).
pub fn global_api_from(path: &Path) -> Result<&'static PdfiumApi, String> {
    let mut guard = PDFIUM_API
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(api) = *guard {
        return Ok(api);
    }
    let api = load_api_from(&[path.as_os_str().to_os_string()])?;
    *guard = Some(api);
    Ok(api)
}

fn decode_utf16le_bytes(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn decode_utf16_units(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

impl PdfiumApi {
    pub fn load_mem_document(
        &self,
        bytes: &[u8],
        password: Option<&CString>,
    ) -> Result<FpdfDocument, c_ulong> {
        let pw_ptr = password.map_or(ptr::null(), |s| s.as_ptr());
        // GEREKÇE: `bytes` çağıran `Document` içinde belge kapatılana dek değişmeden
        // canlı tutulur; `pw_ptr` ya null ya da geçerli NUL sonlu `CString`'dir.
        let doc =
            unsafe { (self.load_mem_document_64)(bytes.as_ptr().cast(), bytes.len(), pw_ptr) };
        if doc.is_null() {
            // GEREKÇE: Başarısız PDFium çağrısından hemen sonra aynı iş parçacığında
            // son hata kodunu okumak güvenlidir.
            let err = unsafe { (self.get_last_error)() };
            Err(err)
        } else {
            Ok(doc)
        }
    }

    pub fn close_document(&self, doc: FpdfDocument) {
        if !doc.is_null() {
            // GEREKÇE: `doc` geçerli bir `FPDF_DOCUMENT` ve yalnızca `Drop` sırasında bir kez kapatılır.
            unsafe { (self.close_document)(doc) };
        }
    }

    pub fn page_count(&self, doc: FpdfDocument) -> usize {
        // GEREKÇE: `doc` canlı bir `FPDF_DOCUMENT` tutamacıdır.
        let n = unsafe { (self.get_page_count)(doc) };
        if n <= 0 { 0 } else { n as usize }
    }

    pub fn page_size_pt(&self, doc: FpdfDocument, index: usize) -> Option<(f32, f32)> {
        let idx = c_int::try_from(index).ok()?;
        let mut size = FsSizeF::default();
        // GEREKÇE: `doc` canlıdır ve `size` geçerli yazılabilir `FsSizeF` işaretçisidir.
        let ok = unsafe { (self.get_page_size_by_index_f)(doc, idx, &mut size) };
        if ok == 0 {
            None
        } else {
            Some((size.width, size.height))
        }
    }

    pub fn meta_text(&self, doc: FpdfDocument, tag: &CString, max_bytes: usize) -> String {
        // GEREKÇE: İlk çağrı null tamponla yalnızca gerekli bayt uzunluğunu sorgular.
        let needed = unsafe { (self.get_meta_text)(doc, tag.as_ptr(), ptr::null_mut(), 0) };
        if needed <= 2 || needed as usize > max_bytes {
            return String::new();
        }
        let mut buf = vec![0u8; needed as usize];
        // GEREKÇE: `buf` tam olarak PDFium'un bildirdiği `needed` bayt uzunluğundadır.
        let written =
            unsafe { (self.get_meta_text)(doc, tag.as_ptr(), buf.as_mut_ptr().cast(), needed) };
        let len = (written as usize).min(buf.len());
        decode_utf16le_bytes(&buf[..len])
    }

    pub fn load_page(&self, doc: FpdfDocument, index: usize) -> Option<FpdfPage> {
        let idx = c_int::try_from(index).ok()?;
        // GEREKÇE: `doc` canlı bir `FPDF_DOCUMENT` tutamacıdır.
        let page = unsafe { (self.load_page)(doc, idx) };
        if page.is_null() { None } else { Some(page) }
    }

    pub fn close_page(&self, page: FpdfPage) {
        if !page.is_null() {
            // GEREKÇE: `page` canlı bir `FPDF_PAGE` ve yalnızca bir kez kapatılır.
            unsafe { (self.close_page)(page) };
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_page_region(
        &self,
        page: FpdfPage,
        dst: &mut [u8],
        bmp_w: u32,
        bmp_h: u32,
        stride: u32,
        crop_x: u32,
        crop_y: u32,
        full_w: u32,
        full_h: u32,
    ) -> bool {
        let (Ok(w), Ok(h), Ok(s)) = (
            c_int::try_from(bmp_w),
            c_int::try_from(bmp_h),
            c_int::try_from(stride),
        ) else {
            return false;
        };
        if w <= 0 || h <= 0 || s <= 0 {
            return false;
        }
        let Some(min_stride) = bmp_w.checked_mul(4) else {
            return false;
        };
        if stride < min_stride {
            return false;
        }
        let Some(needed_len) = (bmp_h as usize).checked_mul(stride as usize) else {
            return false;
        };
        if dst.len() < needed_len {
            return false;
        }
        let (Ok(cx), Ok(cy), Ok(fw), Ok(fh)) = (
            c_int::try_from(crop_x),
            c_int::try_from(crop_y),
            c_int::try_from(full_w),
            c_int::try_from(full_h),
        ) else {
            return false;
        };
        if fw <= 0 || fh <= 0 {
            return false;
        }

        // GEREKÇE: `dst` uzunluğu `bmp_h * stride` bayttan büyüktür ve `FPDFBitmap_Destroy`
        // çağrılana kadar bu fonksiyon içinde canlı ve münhasıran ödünç alınmıştır.
        let bmp =
            unsafe { (self.bitmap_create_ex)(w, h, FPDF_BITMAP_BGRA, dst.as_mut_ptr().cast(), s) };
        if bmp.is_null() {
            return false;
        }
        // GEREKÇE: `bmp` geçerli bitmap tutamacıdır; beyaz opak zemin `0xFFFF_FFFF` doldurulur.
        unsafe { (self.bitmap_fill_rect)(bmp, 0, 0, w, h, 0xFFFF_FFFF) };
        // GEREKÇE: `bmp` ve `page` geçerlidir; negatif `start_x`/`start_y` yalnızca hedef
        // bölgeye düşen pikselleri çizer, `/Rotate` ve CropBox PDFium tarafından uygulanır.
        unsafe {
            (self.render_page_bitmap)(
                bmp,
                page,
                -cx,
                -cy,
                fw,
                fh,
                0,
                FPDF_ANNOT | FPDF_REVERSE_BYTE_ORDER,
            )
        };
        // GEREKÇE: `bmp` yalnızca bu işlevin sahibidir ve `dst` bırakılmadan önce yok edilir.
        unsafe { (self.bitmap_destroy)(bmp) };
        true
    }

    pub fn device_to_page(
        &self,
        page: FpdfPage,
        page_w: c_int,
        page_h: c_int,
        dev_x: c_int,
        dev_y: c_int,
    ) -> Option<(f64, f64)> {
        let mut px: c_double = 0.0;
        let mut py: c_double = 0.0;
        // GEREKÇE: `page` canlıdır ve çıktı işaretçileri yığında geçerli `f64` değişkenleridir.
        let ok = unsafe {
            (self.device_to_page)(
                page, 0, 0, page_w, page_h, 0, dev_x, dev_y, &mut px, &mut py,
            )
        };
        if ok != 0 && px.is_finite() && py.is_finite() {
            Some((px, py))
        } else {
            None
        }
    }

    pub fn page_to_device(
        &self,
        page: FpdfPage,
        page_w: c_int,
        page_h: c_int,
        page_x: f64,
        page_y: f64,
    ) -> Option<(i32, i32)> {
        let mut dx: c_int = 0;
        let mut dy: c_int = 0;
        // GEREKÇE: `page` canlıdır ve çıktı işaretçileri yığında geçerli `c_int` değişkenleridir.
        let ok = unsafe {
            (self.page_to_device)(
                page, 0, 0, page_w, page_h, 0, page_x, page_y, &mut dx, &mut dy,
            )
        };
        if ok != 0 { Some((dx, dy)) } else { None }
    }

    pub fn text_load_page(&self, page: FpdfPage) -> Option<FpdfTextPage> {
        // GEREKÇE: `page` canlı bir `FPDF_PAGE` tutamacıdır.
        let tp = unsafe { (self.text_load_page)(page) };
        if tp.is_null() { None } else { Some(tp) }
    }

    pub fn text_close_page(&self, tp: FpdfTextPage) {
        if !tp.is_null() {
            // GEREKÇE: `tp` canlı bir `FPDF_TEXTPAGE` ve yalnızca bir kez kapatılır.
            unsafe { (self.text_close_page)(tp) };
        }
    }

    pub fn text_count_chars(&self, tp: FpdfTextPage) -> usize {
        // GEREKÇE: `tp` canlı bir `FPDF_TEXTPAGE` tutamacıdır.
        let n = unsafe { (self.text_count_chars)(tp) };
        if n <= 0 { 0 } else { n as usize }
    }

    pub fn char_at(&self, tp: FpdfTextPage, x: f64, y: f64) -> Option<usize> {
        // Güvenlik: TextPage çağrı boyunca açık, koordinatlar PDFium sayfa uzayında.
        let i = unsafe { (self.char_at)(tp, x, y, 12., 12.) };
        usize::try_from(i).ok()
    }

    pub fn text_get_range(&self, tp: FpdfTextPage, start: usize, count: usize) -> String {
        if count == 0 {
            return String::new();
        }
        let (Ok(s), Ok(c)) = (c_int::try_from(start), c_int::try_from(count)) else {
            return String::new();
        };
        let mut buf = vec![0u16; count + 1];
        // GEREKÇE: `fpdf_text.h` sözleşmesine göre `buf` `count + 1` UTF-16 birimi tutar.
        let written = unsafe { (self.text_get_text)(tp, s, c, buf.as_mut_ptr()) };
        if written <= 0 {
            return String::new();
        }
        let n = (written as usize).min(buf.len());
        decode_utf16_units(&buf[..n])
    }

    pub fn text_get_bounded(
        &self,
        tp: FpdfTextPage,
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
        max_units: usize,
    ) -> String {
        // GEREKÇE: Null tamponla yalnızca gereken UTF-16 birim sayısı sorgulanır.
        let needed = unsafe {
            (self.text_get_bounded_text)(tp, left, top, right, bottom, ptr::null_mut(), 0)
        };
        if needed <= 0 {
            return String::new();
        }
        let want = (needed as usize).min(max_units);
        let Ok(buflen) = c_int::try_from(want + 1) else {
            return String::new();
        };
        let mut buf = vec![0u16; want + 1];
        // GEREKÇE: `buf` uzunluğu `buflen` UTF-16 birimine eşittir.
        let written = unsafe {
            (self.text_get_bounded_text)(tp, left, top, right, bottom, buf.as_mut_ptr(), buflen)
        };
        if written <= 0 {
            return String::new();
        }
        let n = (written as usize).min(buf.len());
        decode_utf16_units(&buf[..n])
    }

    pub fn text_find_start(
        &self,
        tp: FpdfTextPage,
        query_utf16_nul: &[u16],
        flags: c_ulong,
        start_index: c_int,
    ) -> Option<FpdfSchHandle> {
        if query_utf16_nul.last() != Some(&0) {
            return None;
        }
        // GEREKÇE: `tp` canlıdır ve `query_utf16_nul` NUL sonlu UTF-16 dizisidir.
        let h = unsafe { (self.text_find_start)(tp, query_utf16_nul.as_ptr(), flags, start_index) };
        if h.is_null() { None } else { Some(h) }
    }

    pub fn text_find_next(&self, h: FpdfSchHandle) -> bool {
        // GEREKÇE: `h` canlı bir `FPDF_SCHHANDLE` tutamacıdır.
        unsafe { (self.text_find_next)(h) != 0 }
    }

    pub fn text_sch_result_index(&self, h: FpdfSchHandle) -> i32 {
        // GEREKÇE: `h` canlı bir `FPDF_SCHHANDLE` tutamacıdır.
        unsafe { (self.text_get_sch_result_index)(h) }
    }

    pub fn text_sch_count(&self, h: FpdfSchHandle) -> i32 {
        // GEREKÇE: `h` canlı bir `FPDF_SCHHANDLE` tutamacıdır.
        unsafe { (self.text_get_sch_count)(h) }
    }

    pub fn text_find_close(&self, h: FpdfSchHandle) {
        if !h.is_null() {
            // GEREKÇE: `h` yalnızca `Drop` sırasında bir kez kapatılır.
            unsafe { (self.text_find_close)(h) };
        }
    }

    pub fn text_rects(&self, tp: FpdfTextPage, start: c_int, count: c_int) -> Vec<[f64; 4]> {
        // GEREKÇE: `tp` canlı bir `FPDF_TEXTPAGE` tutamacıdır.
        let n = unsafe { (self.text_count_rects)(tp, start, count) };
        if n <= 0 {
            return Vec::new();
        }
        let mut rects = Vec::with_capacity((n as usize).min(256));
        for i in 0..n {
            let (mut l, mut t, mut r, mut b) = (0.0, 0.0, 0.0, 0.0);
            // GEREKÇE: Çıktı işaretçileri yığında geçerli `f64` değişkenleridir.
            let ok = unsafe { (self.text_get_rect)(tp, i, &mut l, &mut t, &mut r, &mut b) };
            if ok != 0 && l.is_finite() && t.is_finite() && r.is_finite() && b.is_finite() {
                rects.push([l, t, r, b]);
            }
        }
        rects
    }

    pub fn link_load_web_links(&self, tp: FpdfTextPage) -> Option<FpdfPageLink> {
        // GEREKÇE: `tp` canlı bir `FPDF_TEXTPAGE` tutamacıdır.
        let wl = unsafe { (self.link_load_web_links)(tp) };
        if wl.is_null() { None } else { Some(wl) }
    }

    pub fn link_count_web_links(&self, wl: FpdfPageLink) -> usize {
        // GEREKÇE: `wl` canlı bir `FPDF_PAGELINK` tutamacıdır.
        let n = unsafe { (self.link_count_web_links)(wl) };
        if n <= 0 { 0 } else { n as usize }
    }

    pub fn link_get_url(&self, wl: FpdfPageLink, index: usize) -> String {
        let Ok(idx) = c_int::try_from(index) else {
            return String::new();
        };
        // GEREKÇE: Null tamponla gereken 16-bit birim sayısı sorgulanır.
        let needed = unsafe { (self.link_get_url)(wl, idx, ptr::null_mut(), 0) };
        if needed <= 1 || needed > 16_384 {
            return String::new();
        }
        let mut buf = vec![0u16; needed as usize];
        // GEREKÇE: `buf` uzunluğu `needed` 16-bit birime eşittir.
        let written = unsafe { (self.link_get_url)(wl, idx, buf.as_mut_ptr(), needed) };
        if written <= 0 {
            return String::new();
        }
        let n = (written as usize).min(buf.len());
        decode_utf16_units(&buf[..n])
    }

    pub fn link_get_text_range(&self, wl: FpdfPageLink, index: usize) -> Option<(usize, usize)> {
        let idx = c_int::try_from(index).ok()?;
        let (mut start, mut count) = (0, 0);
        // GEREKÇE: Çıktı işaretçileri yığında geçerli `c_int` değişkenleridir.
        let ok = unsafe { (self.link_get_text_range)(wl, idx, &mut start, &mut count) };
        if ok != 0 && start >= 0 && count > 0 {
            Some((start as usize, count as usize))
        } else {
            None
        }
    }

    pub fn link_web_rects(&self, wl: FpdfPageLink, index: usize) -> Vec<[f64; 4]> {
        let Ok(idx) = c_int::try_from(index) else {
            return Vec::new();
        };
        // GEREKÇE: `wl` canlı bir `FPDF_PAGELINK` tutamacıdır.
        let n = unsafe { (self.link_count_rects)(wl, idx) };
        if n <= 0 {
            return Vec::new();
        }
        let mut rects = Vec::with_capacity((n as usize).min(64));
        for ri in 0..n {
            let (mut l, mut t, mut r, mut b) = (0.0, 0.0, 0.0, 0.0);
            // GEREKÇE: Çıktı işaretçileri yığında geçerli `f64` değişkenleridir.
            let ok = unsafe { (self.link_get_rect)(wl, idx, ri, &mut l, &mut t, &mut r, &mut b) };
            if ok != 0 && l.is_finite() && t.is_finite() && r.is_finite() && b.is_finite() {
                rects.push([l, t, r, b]);
            }
        }
        rects
    }

    pub fn link_close_web_links(&self, wl: FpdfPageLink) {
        if !wl.is_null() {
            // GEREKÇE: `wl` yalnızca `Drop` sırasında bir kez kapatılır.
            unsafe { (self.link_close_web_links)(wl) };
        }
    }

    pub fn bookmark_first_child(
        &self,
        doc: FpdfDocument,
        parent: FpdfBookmark,
    ) -> Option<FpdfBookmark> {
        // GEREKÇE: `doc` canlıdır; `parent` null olabilir (kök düzey).
        let bm = unsafe { (self.bookmark_get_first_child)(doc, parent) };
        if bm.is_null() { None } else { Some(bm) }
    }

    pub fn bookmark_next_sibling(
        &self,
        doc: FpdfDocument,
        bm: FpdfBookmark,
    ) -> Option<FpdfBookmark> {
        // GEREKÇE: `doc` ve `bm` canlıdır.
        let next = unsafe { (self.bookmark_get_next_sibling)(doc, bm) };
        if next.is_null() { None } else { Some(next) }
    }

    pub fn bookmark_title(&self, bm: FpdfBookmark, max_bytes: usize) -> String {
        // GEREKÇE: Null tamponla gereken UTF-16LE bayt uzunluğu sorgulanır.
        let needed = unsafe { (self.bookmark_get_title)(bm, ptr::null_mut(), 0) };
        if needed <= 2 || needed as usize > max_bytes {
            return String::new();
        }
        let mut buf = vec![0u8; needed as usize];
        // GEREKÇE: `buf` uzunluğu `needed` bayttır.
        let written = unsafe { (self.bookmark_get_title)(bm, buf.as_mut_ptr().cast(), needed) };
        let len = (written as usize).min(buf.len());
        decode_utf16le_bytes(&buf[..len])
    }

    pub fn bookmark_dest(&self, doc: FpdfDocument, bm: FpdfBookmark) -> Option<FpdfDest> {
        // GEREKÇE: `doc` ve `bm` canlıdır.
        let dest = unsafe { (self.bookmark_get_dest)(doc, bm) };
        if dest.is_null() { None } else { Some(dest) }
    }

    pub fn bookmark_action(&self, bm: FpdfBookmark) -> Option<FpdfAction> {
        // GEREKÇE: `bm` canlıdır.
        let act = unsafe { (self.bookmark_get_action)(bm) };
        if act.is_null() { None } else { Some(act) }
    }

    pub fn dest_page_index(&self, doc: FpdfDocument, dest: FpdfDest) -> Option<usize> {
        // GEREKÇE: `doc` ve `dest` canlıdır.
        let idx = unsafe { (self.dest_get_dest_page_index)(doc, dest) };
        if idx >= 0 { Some(idx as usize) } else { None }
    }

    pub fn dest_location_y(&self, dest: FpdfDest) -> Option<f32> {
        let (mut has_x, mut has_y, mut has_z) = (0, 0, 0);
        let (mut x, mut y, mut z) = (0.0f32, 0.0f32, 0.0f32);
        // GEREKÇE: `dest` canlıdır ve çıktı işaretçileri yığında geçerli değişkenlerdir.
        let ok = unsafe {
            (self.dest_get_location_in_page)(
                dest, &mut has_x, &mut has_y, &mut has_z, &mut x, &mut y, &mut z,
            )
        };
        if ok != 0 && has_y != 0 && y.is_finite() {
            Some(y)
        } else {
            None
        }
    }

    pub fn action_type(&self, action: FpdfAction) -> c_ulong {
        // GEREKÇE: `action` canlıdır.
        unsafe { (self.action_get_type)(action) }
    }

    pub fn action_dest(&self, doc: FpdfDocument, action: FpdfAction) -> Option<FpdfDest> {
        // GEREKÇE: `doc` ve `action` canlıdır.
        let dest = unsafe { (self.action_get_dest)(doc, action) };
        if dest.is_null() { None } else { Some(dest) }
    }

    pub fn action_uri(&self, doc: FpdfDocument, action: FpdfAction) -> Option<String> {
        // GEREKÇE: Null tamponla gereken bayt uzunluğu sorgulanır.
        let needed = unsafe { (self.action_get_uri_path)(doc, action, ptr::null_mut(), 0) };
        if needed <= 1 || needed > 16_384 {
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        // GEREKÇE: `buf` uzunluğu `needed` bayttır.
        let written =
            unsafe { (self.action_get_uri_path)(doc, action, buf.as_mut_ptr().cast(), needed) };
        let len = (written as usize).min(buf.len());
        let end = buf[..len].iter().position(|&b| b == 0).unwrap_or(len);
        std::str::from_utf8(&buf[..end]).ok().map(str::to_owned)
    }

    pub fn link_at_point(&self, page: FpdfPage, page_x: f64, page_y: f64) -> Option<FpdfLink> {
        // GEREKÇE: `page` canlı bir `FPDF_PAGE` tutamacıdır.
        let link = unsafe { (self.link_get_link_at_point)(page, page_x, page_y) };
        if link.is_null() { None } else { Some(link) }
    }

    pub fn link_dest(&self, doc: FpdfDocument, link: FpdfLink) -> Option<FpdfDest> {
        // GEREKÇE: `doc` ve `link` canlıdır.
        let dest = unsafe { (self.link_get_dest)(doc, link) };
        if dest.is_null() { None } else { Some(dest) }
    }

    pub fn link_action(&self, link: FpdfLink) -> Option<FpdfAction> {
        // GEREKÇE: `link` canlıdır.
        let act = unsafe { (self.link_get_action)(link) };
        if act.is_null() { None } else { Some(act) }
    }

    pub fn link_enumerate(&self, page: FpdfPage) -> Vec<FpdfLink> {
        let mut pos: c_int = 0;
        let mut links = Vec::new();
        while links.len() < 4096 {
            let mut link: FpdfLink = ptr::null_mut();
            // GEREKÇE: `page` canlıdır; `pos` ve `link` yığında geçerli değişkenlerdir.
            let ok = unsafe { (self.link_enumerate)(page, &mut pos, &mut link) };
            if ok == 0 || link.is_null() {
                break;
            }
            links.push(link);
        }
        links
    }

    pub fn link_annot_rect(&self, link: FpdfLink) -> Option<[f64; 4]> {
        let mut rect = FsRectF::default();
        // GEREKÇE: `link` canlıdır ve `rect` yığında geçerli yazılabilir yapıdır.
        let ok = unsafe { (self.link_get_annot_rect)(link, &mut rect) };
        if ok != 0
            && rect.left.is_finite()
            && rect.top.is_finite()
            && rect.right.is_finite()
            && rect.bottom.is_finite()
        {
            Some([
                f64::from(rect.left),
                f64::from(rect.top),
                f64::from(rect.right),
                f64::from(rect.bottom),
            ])
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_order_respects_env_exe_then_soname() {
        let c = search_candidates_from(
            Some(OsStr::new("/ozel/libpdfium.so")),
            Some(Path::new("/opt/nvgui/bin/nvgui-pdf")),
        );
        assert_eq!(c.len(), 3);
        assert_eq!(c[0], OsString::from("/ozel/libpdfium.so"));
        assert_eq!(c[1], OsString::from("/opt/nvgui/bin/../lib/libpdfium.so"));
        assert_eq!(c[2], OsString::from("libpdfium.so"));

        let c_empty = search_candidates_from(Some(OsStr::new("")), None);
        assert_eq!(c_empty, vec![OsString::from("libpdfium.so")]);
    }

    #[test]
    fn missing_library_returns_turkish_error_without_panic() {
        let err = load_api_from(&[OsString::from("/var/olmayan/libpdfium.so")])
            .err()
            .expect("hata bekleniyordu");
        assert!(err.contains("bulunamadı"), "mesaj: {err}");
    }
}
