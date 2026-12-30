use std::ffi::{CStr, CString, c_char, c_float, c_int, c_uchar, c_void};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Glyph, Line, Rect};

const LSTM_ONLY: c_int = 1;
const SPARSE_TEXT: c_int = 11;
const LEVEL_LINE: c_int = 2;
const LEVEL_WORD: c_int = 3;
const LEVEL_SYMBOL: c_int = 4;
const SYSTEM_DATA: [&str; 6] = [
    "/usr/local/share/glint/tessdata",
    "/usr/share/glint/tessdata",
    "/usr/local/share/tessdata",
    "/usr/share/tessdata",
    "/usr/share/tesseract/tessdata",
    "/usr/share/tesseract-ocr/5/tessdata",
];
const MIN_CONFIDENCE: f32 = 40.0;
const SURE_CONFIDENCE: f32 = 80.0;

type CancelFunc = extern "C" fn(*mut c_void, c_int) -> bool;

extern "C" fn should_stop(stop: *mut c_void, _words: c_int) -> bool {
    unsafe { &*(stop as *const AtomicBool) }.load(Ordering::Relaxed)
}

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
    fn TessMonitorCreate() -> *mut c_void;
    fn TessMonitorDelete(monitor: *mut c_void);
    fn TessMonitorSetCancelFunc(monitor: *mut c_void, cancel: CancelFunc);
    fn TessMonitorSetCancelThis(monitor: *mut c_void, this: *mut c_void);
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

fn data_dirs() -> Vec<PathBuf> {
    let own = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share")))
        .map(|d| d.join("glint/tessdata"));
    let system = std::env::var_os("TESSDATA_PREFIX").map(PathBuf::from);
    own.into_iter().chain(system).chain(SYSTEM_DATA.map(PathBuf::from)).collect()
}

pub fn find_language(data_dir: Option<&Path>, lang: &str) -> Option<PathBuf> {
    let dirs = data_dir.map_or_else(data_dirs, |d| vec![d.to_path_buf()]);
    let file = format!("{lang}.traineddata");
    dirs.into_iter().find(|d| d.join(&file).is_file())
}

#[derive(Debug, Default)]
pub struct Reading {
    pub lines: Vec<Line>,
    pub doubtful: Vec<Rect>,
    pub certain: Vec<Rect>,
    pub text_width: i32,
}

pub struct Engine {
    api: *mut c_void,
}

impl Engine {
    pub fn new(data_dir: Option<&Path>, lang: &str) -> Result<Self, EngineError> {
        let dir = find_language(data_dir, lang)
            .ok_or_else(|| EngineError::MissingLanguage(lang.into()))?;
        let dir = dir.to_str().and_then(|d| CString::new(d).ok());
        let dir = dir.ok_or(EngineError::Start)?;
        let lang = CString::new(lang).map_err(|_| EngineError::Start)?;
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
            if TessBaseAPIInit2(engine.api, dir.as_ptr(), lang.as_ptr(), LSTM_ONLY) != 0 {
                return Err(EngineError::Start);
            }
            TessBaseAPISetPageSegMode(engine.api, SPARSE_TEXT);
            Ok(engine)
        }
    }

    pub fn read(
        &mut self,
        gray: &[u8],
        w: u32,
        h: u32,
        stop: &AtomicBool,
    ) -> Result<Reading, EngineError> {
        if w == 0 || h == 0 || gray.len() != w as usize * h as usize {
            return Err(EngineError::BadImage);
        }
        unsafe {
            TessBaseAPISetImage(self.api, gray.as_ptr(), w as i32, h as i32, 1, w as i32);
            TessBaseAPISetSourceResolution(self.api, 150);
            let monitor = TessMonitorCreate();
            TessMonitorSetCancelFunc(monitor, should_stop);
            TessMonitorSetCancelThis(monitor, stop as *const AtomicBool as *mut c_void);
            let ok = TessBaseAPIRecognize(self.api, monitor) == 0;
            TessMonitorDelete(monitor);
            let reading = if ok { self.collect() } else { Reading::default() };
            TessBaseAPIClear(self.api);
            if ok { Ok(reading) } else { Err(EngineError::Read) }
        }
    }

    unsafe fn collect(&mut self) -> Reading {
        let mut lines: Vec<Line> = Vec::new();
        let mut doubtful: Vec<Rect> = Vec::new();
        let mut certain: Vec<Rect> = Vec::new();
        let mut text_width = 0;
        unsafe {
            let it = TessBaseAPIGetIterator(self.api);
            if it.is_null() {
                return Reading::default();
            }
            let page = TessResultIteratorGetPageIterator(it);
            let mut keep = false;
            let mut new_word = false;
            let mut words = Vec::new();
            loop {
                if TessPageIteratorIsAtBeginningOf(page, LEVEL_LINE) != 0 {
                    lines.push(Line::default());
                    doubtful_runs(&mut words, &mut doubtful);
                }
                if TessPageIteratorIsAtBeginningOf(page, LEVEL_WORD) != 0 {
                    let confidence = TessResultIteratorConfidence(it, LEVEL_WORD);
                    keep = confidence >= MIN_CONFIDENCE;
                    if let Some(rect) = bounding_box(page, LEVEL_WORD) {
                        text_width += rect.w;
                        let sure = confidence >= SURE_CONFIDENCE;
                        if sure {
                            certain.push(rect);
                        }
                        words.push(Word { rect, sure });
                    }
                    new_word = true;
                }
                if keep
                    && let Some(line) = lines.last_mut()
                    && let Some(rect) = bounding_box(page, LEVEL_SYMBOL)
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
            doubtful_runs(&mut words, &mut doubtful);
            TessResultIteratorDelete(it);
        }
        lines.retain(|l| !l.glyphs.is_empty());
        Reading { lines, doubtful, certain, text_width }
    }
}

struct Word {
    rect: Rect,
    sure: bool,
}

fn doubtful_runs(words: &mut Vec<Word>, out: &mut Vec<Rect>) {
    let close = |a: &Word, b: &Word| b.rect.x - a.rect.right() < 3 * a.rect.h.max(b.rect.h);
    let cover = |run: &[Word]| run.iter().fold(Rect::default(), |r, w| r.union(&w.rect));
    for part in words.chunk_by(close) {
        let unsure = part.iter().filter(|w| !w.sure).count();
        if unsure * 3 >= part.len() {
            out.push(cover(part));
        } else {
            let runs = part.chunk_by(|a, b| a.sure == b.sure);
            out.extend(runs.filter(|run| !run[0].sure).map(cover));
        }
    }
    words.clear();
}

unsafe fn bounding_box(page: *const c_void, level: c_int) -> Option<Rect> {
    let (mut l, mut t, mut r, mut b) = (0, 0, 0, 0);
    let ok = unsafe {
        TessPageIteratorBoundingBox(page, level, &mut l, &mut t, &mut r, &mut b)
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
