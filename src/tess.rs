use std::ffi::{CStr, CString, c_char, c_float, c_int, c_uchar, c_void};
use std::fmt;
use std::path::{Path, PathBuf};
use std::ptr;

use crate::{Glyph, Line, Rect};

const LSTM_ONLY: c_int = 1;
const SPARSE_TEXT: c_int = 11;
const LEVEL_LINE: c_int = 2;
const LEVEL_WORD: c_int = 3;
const LEVEL_SYMBOL: c_int = 4;
const MIN_CONFIDENCE: f32 = 40.0;

unsafe extern "C" {
    fn TessBaseAPICreate() -> *mut c_void;
    fn TessBaseAPIDelete(api: *mut c_void);
    fn TessBaseAPIInit2(
        api: *mut c_void,
        path: *const c_char,
        lang: *const c_char,
        mode: c_int,
    ) -> c_int;
    fn TessBaseAPISetVariable(
        api: *mut c_void,
        name: *const c_char,
        value: *const c_char,
    ) -> c_int;
    fn TessBaseAPISetPageSegMode(api: *mut c_void, mode: c_int);
    fn TessBaseAPISetImage(
        api: *mut c_void,
        data: *const c_uchar,
        width: c_int,
        height: c_int,
        bytes_per_pixel: c_int,
        bytes_per_line: c_int,
    );
    fn TessBaseAPISetSourceResolution(api: *mut c_void, ppi: c_int);
    fn TessBaseAPIRecognize(api: *mut c_void, monitor: *mut c_void) -> c_int;
    fn TessBaseAPIGetIterator(api: *mut c_void) -> *mut c_void;
    fn TessBaseAPIClear(api: *mut c_void);
    fn TessResultIteratorDelete(it: *mut c_void);
    fn TessResultIteratorGetPageIterator(it: *mut c_void) -> *mut c_void;
    fn TessResultIteratorNext(it: *mut c_void, level: c_int) -> c_int;
    fn TessResultIteratorGetUTF8Text(it: *const c_void, level: c_int) -> *mut c_char;
    fn TessResultIteratorConfidence(it: *const c_void, level: c_int) -> c_float;
    fn TessPageIteratorIsAtBeginningOf(it: *const c_void, level: c_int) -> c_int;
    fn TessPageIteratorBoundingBox(
        it: *const c_void,
        level: c_int,
        left: *mut c_int,
        top: *mut c_int,
        right: *mut c_int,
        bottom: *mut c_int,
    ) -> c_int;
    fn TessDeleteText(text: *mut c_char);
    fn omp_set_num_threads(count: c_int);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    MissingLanguage(String),
    Start,
    BadImage,
    Read,
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::MissingLanguage(lang) => write!(f, "language data missing: {lang}"),
            Self::Start => write!(f, "the text reader could not start"),
            Self::BadImage => write!(f, "the image size is invalid"),
            Self::Read => write!(f, "the text reader failed"),
        }
    }
}

impl std::error::Error for EngineError {}

pub fn default_data_dir() -> PathBuf {
    std::env::var_os("TESSDATA_PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/usr/share/tessdata".into())
}

pub fn has_language(dir: &Path, lang: &str) -> bool {
    dir.join(format!("{lang}.traineddata")).is_file()
}

pub struct Engine {
    api: *mut c_void,
}

impl Engine {
    pub fn new(data_dir: Option<&Path>, langs: &str) -> Result<Self, EngineError> {
        let dir = data_dir.map(Path::to_path_buf).unwrap_or_else(default_data_dir);
        if let Some(lang) = langs.split('+').find(|l| !has_language(&dir, l)) {
            return Err(EngineError::MissingLanguage(lang.into()));
        }
        let dir = dir.to_str().and_then(|d| CString::new(d).ok());
        let dir = dir.ok_or(EngineError::Start)?;
        let langs = CString::new(langs).map_err(|_| EngineError::Start)?;
        unsafe {
            omp_set_num_threads(1);
            let engine = Self { api: TessBaseAPICreate() };
            if engine.api.is_null() {
                return Err(EngineError::Start);
            }
            TessBaseAPISetVariable(
                engine.api,
                c"debug_file".as_ptr(),
                c"/dev/null".as_ptr(),
            );
            if TessBaseAPIInit2(engine.api, dir.as_ptr(), langs.as_ptr(), LSTM_ONLY) != 0 {
                return Err(EngineError::Start);
            }
            TessBaseAPISetPageSegMode(engine.api, SPARSE_TEXT);
            Ok(engine)
        }
    }

    pub fn read(&mut self, gray: &[u8], w: u32, h: u32) -> Result<Vec<Line>, EngineError> {
        if w == 0 || h == 0 || gray.len() != w as usize * h as usize {
            return Err(EngineError::BadImage);
        }
        unsafe {
            TessBaseAPISetImage(self.api, gray.as_ptr(), w as i32, h as i32, 1, w as i32);
            TessBaseAPISetSourceResolution(self.api, 150);
            let ok = TessBaseAPIRecognize(self.api, ptr::null_mut()) == 0;
            let lines = if ok { self.collect() } else { Vec::new() };
            TessBaseAPIClear(self.api);
            if ok { Ok(lines) } else { Err(EngineError::Read) }
        }
    }

    unsafe fn collect(&mut self) -> Vec<Line> {
        let mut lines: Vec<Line> = Vec::new();
        unsafe {
            let it = TessBaseAPIGetIterator(self.api);
            if it.is_null() {
                return lines;
            }
            let page = TessResultIteratorGetPageIterator(it);
            let mut keep = false;
            let mut new_word = false;
            loop {
                if TessPageIteratorIsAtBeginningOf(page, LEVEL_LINE) != 0 {
                    lines.push(Line::default());
                }
                if TessPageIteratorIsAtBeginningOf(page, LEVEL_WORD) != 0 {
                    keep = TessResultIteratorConfidence(it, LEVEL_WORD) >= MIN_CONFIDENCE;
                    new_word = true;
                }
                if keep
                    && let Some(line) = lines.last_mut()
                    && let Some(rect) = bounding_box(page)
                {
                    let raw = TessResultIteratorGetUTF8Text(it, LEVEL_SYMBOL);
                    if !raw.is_null() {
                        let text = CStr::from_ptr(raw).to_string_lossy().trim().to_string();
                        TessDeleteText(raw);
                        if !text.is_empty() {
                            line.rect = line.rect.union(&rect);
                            line.glyphs.push(Glyph {
                                text,
                                rect,
                                space_before: new_word && !line.glyphs.is_empty(),
                            });
                            new_word = false;
                        }
                    }
                }
                if TessResultIteratorNext(it, LEVEL_SYMBOL) == 0 {
                    break;
                }
            }
            TessResultIteratorDelete(it);
        }
        lines.retain(|l| !l.glyphs.is_empty());
        lines
    }
}

unsafe fn bounding_box(page: *const c_void) -> Option<Rect> {
    let (mut l, mut t, mut r, mut b) = (0, 0, 0, 0);
    let ok = unsafe {
        TessPageIteratorBoundingBox(page, LEVEL_SYMBOL, &mut l, &mut t, &mut r, &mut b)
    };
    (ok != 0).then(|| Rect::new(l, t, r - l, b - t))
}

impl Drop for Engine {
    fn drop(&mut self) {
        if !self.api.is_null() {
            unsafe { TessBaseAPIDelete(self.api) }
        }
    }
}
