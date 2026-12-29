//! The text of a window read off its picture, for the windows UI
//! Automation is blind to (canvas apps, remote desktops, games, some
//! toolkits of their own). Windows' own OCR does the reading, so nothing
//! is bundled and no picture leaves the machine.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindow};

/// Screen pixels: left, top, right, bottom.
type Rect = (i32, i32, i32, i32);

/// One word the OCR read, and where it is on the screen.
pub struct Word {
    pub text: String,
    /// Screen pixels: left, top, right, bottom.
    pub rect: Rect,
}

/// A reading given up on still runs to its end, as Windows offers no way
/// to stop it. More than this many at once are refused, so a window that
/// hangs every reading can not pile up threads.
const MOST_AT_ONCE: usize = 3;

static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Counts a reading out when its thread ends, however it ends.
struct Reading;

impl Drop for Reading {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The words of window `hwnd`, read off its picture with Windows' own OCR,
/// each with its box in screen pixels. Only that one window is pictured,
/// never the whole screen, and it is pictured as Windows draws it, so a
/// window behind another reads too.
///
/// The caller answers for the grants and the never read list: this reads
/// whatever window it is handed, so ask it only for a window the human let
/// the session see and that is not among those never read.
///
/// The work runs on a thread of its own and is waited for no longer than
/// `wait`, so a slow OCR or a hung window never holds the engine. Running
/// out of time is an error, as is a Windows with no OCR language installed.
pub fn words(hwnd: isize, wait: Duration) -> Result<Vec<Word>, String> {
    if RUNNING.fetch_add(1, Ordering::SeqCst) >= MOST_AT_ONCE {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        return Err(
            "earlier readings of a window's text are still running, so this one was not \
             started; try again in a moment"
                .into(),
        );
    }
    let reading = Reading;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("takeover-ocr".into())
        .spawn(move || {
            let _reading = reading;
            let _ = tx.send(read(hwnd));
        })
        .map_err(|e| format!("the reading of the window's text could not start: {e}"))?;
    match rx.recv_timeout(wait) {
        Ok(read) => read,
        Err(RecvTimeoutError::Timeout) => Err(format!(
            "reading the window's text took longer than {} ms, so it was given up",
            wait.as_millis()
        )),
        Err(RecvTimeoutError::Disconnected) => {
            Err("the reading of the window's text stopped without an answer".into())
        }
    }
}

/// The picture of the window and its reading, on the thread [`words`]
/// started for it.
fn read(id: isize) -> Result<Vec<Word>, String> {
    unsafe {
        // The window's place and its picture must both be in real pixels,
        // whatever the process was told before this thread began.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let h = super::hwnd(id);
        if !IsWindow(Some(h)).as_bool() {
            return Err("the window is gone".into());
        }
        if IsIconic(h).as_bool() {
            return Err("the window is minimized, so there is nothing to read".into());
        }
        let at = super::window_rect(id);
        let (width, height) = (at.right - at.left, at.bottom - at.top);
        if width <= 0 || height <= 0 {
            return Err("the window has no size".into());
        }
        let (pixels, _) = super::print(h, at)?;
        let (width, height) = (width as u32, height as u32);
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let read = recognise(pixels, width, height);
        if init.is_ok() {
            CoUninitialize();
        }
        let (boxes, (w, h)) = read?;
        let scale = (width as f64 / w as f64, height as f64 / h as f64);
        Ok(boxes
            .into_iter()
            .map(|(text, at_picture)| Word {
                text,
                rect: to_screen(at_picture, (at.left, at.top), scale),
            })
            .collect())
    }
}

/// The words in a picture of 32 bit BGR rows, each with its box in the
/// pixels of the picture as it was handed to the OCR (x, y, width, height),
/// and the size of that picture, which is smaller than `width` by `height`
/// when the OCR takes none that large.
#[allow(clippy::type_complexity)]
fn recognise(
    mut pixels: Vec<u8>,
    width: u32,
    height: u32,
) -> Result<(Vec<(String, (f32, f32, f32, f32))>, (u32, u32)), String> {
    let engine = engine()?;
    let failed = |e: windows::core::Error| {
        format!(
            "Windows' OCR could not read the picture: {}",
            super::win_err(e)
        )
    };
    let most = OcrEngine::MaxImageDimension().map_err(failed)?;
    let (w, h) = fitted(width, height, most);
    if (w, h) != (width, height) {
        pixels = shrunk(&pixels, width, height, w, h);
    }
    // GDI leaves the fourth byte as it likes, and the OCR would take it
    // for how see-through each pixel is.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    let read = || -> windows::core::Result<Vec<(String, (f32, f32, f32, f32))>> {
        let writer = DataWriter::new()?;
        writer.WriteBytes(&pixels)?;
        let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &writer.DetachBuffer()?,
            BitmapPixelFormat::Bgra8,
            w as i32,
            h as i32,
            BitmapAlphaMode::Premultiplied,
        )?;
        let result = engine.RecognizeAsync(&bitmap)?.join()?;
        let mut out = Vec::new();
        for line in result.Lines()? {
            for word in line.Words()? {
                let b = word.BoundingRect()?;
                out.push((word.Text()?.to_string(), (b.X, b.Y, b.Width, b.Height)));
            }
        }
        Ok(out)
    };
    Ok((read().map_err(failed)?, (w, h)))
}

/// The OCR in the languages the human uses, else in English, else in
/// whichever language Windows has one for.
fn engine() -> Result<OcrEngine, String> {
    // A language Windows has no OCR for gives an error that holds nothing,
    // so every failure here only means: try the next.
    if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(engine);
    }
    let of = |language: windows::core::Result<Language>| {
        language.and_then(|l| OcrEngine::TryCreateFromLanguage(&l))
    };
    if let Ok(engine) = of(Language::CreateLanguage(&HSTRING::from("en-US"))) {
        return Ok(engine);
    }
    of(OcrEngine::AvailableRecognizerLanguages().and_then(|all| all.GetAt(0))).map_err(|_| {
        "Windows has no OCR language installed, so the window's text can not be read off its \
         picture. Add one in Settings, Time and language, Language and region: a language \
         whose options list optical character recognition"
            .to_string()
    })
}

/// `width` by `height` made to fit within `most` each way, keeping its shape.
fn fitted(width: u32, height: u32, most: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= most || most == 0 {
        return (width, height);
    }
    let side = |n: u32| ((n as u64 * most as u64 / longest as u64) as u32).max(1);
    (side(width), side(height))
}

/// A picture of 32 bit rows made smaller, each new pixel the mean of the
/// old ones it covers, which keeps thin letters readable where taking
/// every nth pixel would break them.
fn shrunk(pixels: &[u8], width: u32, height: u32, w: u32, h: u32) -> Vec<u8> {
    let (width, height, w, h) = (width as usize, height as usize, w as usize, h as usize);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let (top, bottom) = (
            y * height / h,
            ((y + 1) * height / h).max(y * height / h + 1),
        );
        for x in 0..w {
            let (left, right) = (x * width / w, ((x + 1) * width / w).max(x * width / w + 1));
            let mut sum = [0u32; 4];
            for row in top..bottom.min(height) {
                for col in left..right.min(width) {
                    let at = (row * width + col) * 4;
                    for (s, p) in sum.iter_mut().zip(&pixels[at..at + 4]) {
                        *s += *p as u32;
                    }
                }
            }
            let n = ((bottom.min(height) - top) * (right.min(width) - left)).max(1) as u32;
            out.extend(sum.iter().map(|s| (s / n) as u8));
        }
    }
    out
}

/// A box in the picture (x, y, width, height) as a box on the screen: the
/// picture's pixels times `scale`, which is how much smaller the picture
/// was made, from the window's corner at `origin`. Rounded outward, so the
/// box never loses the edge of a letter.
fn to_screen(b: (f32, f32, f32, f32), origin: (i32, i32), scale: (f64, f64)) -> Rect {
    let (x, y, w, h) = (b.0 as f64, b.1 as f64, b.2 as f64, b.3 as f64);
    (
        origin.0 + (x * scale.0).floor() as i32,
        origin.1 + (y * scale.1).floor() as i32,
        origin.0 + ((x + w) * scale.0).ceil() as i32,
        origin.1 + ((y + h) * scale.1).ceil() as i32,
    )
}

/// The most words a phrase that can be pressed holds: a button, a tab or
/// a menu item is seldom longer, and running text nearly always is.
const PHRASE_WORDS: usize = 4;

/// The most letters such a phrase holds, spaces counted.
const PHRASE_LETTERS: usize = 40;

/// Where `name` stands among `words`: one box per place, spanning the
/// words of the name, in reading order. Letter case and punctuation do not
/// count, and a name of several words is found across neighbouring words
/// on one line. Where the name is read as whole words, only those places
/// are given; a place inside a longer word (Save in Autosave) counts only
/// when there is none.
pub fn find(words: &[Word], name: &str) -> Vec<Rect> {
    let want: Vec<String> = name
        .split_whitespace()
        .map(plain)
        .filter(|w| !w.is_empty())
        .collect();
    if want.is_empty() {
        return Vec::new();
    }
    let joined = want.concat();
    let read: Vec<(String, Rect)> = words
        .iter()
        .map(|w| (plain(&w.text), w.rect))
        .filter(|(text, _)| !text.is_empty())
        .collect();
    let rects: Vec<Rect> = read.iter().map(|(_, r)| *r).collect();
    let (mut whole, mut inside) = (Vec::new(), Vec::new());
    for run in runs(&rects) {
        let mut i = 0;
        while i < run.len() {
            let texts: Vec<&str> = run[i..].iter().map(|&w| read[w].0.as_str()).collect();
            match fit(&texts, &want, &joined) {
                Some((n, exact)) => {
                    let at = span(run[i..i + n].iter().map(|&w| rects[w]));
                    if exact { &mut whole } else { &mut inside }.push(at);
                    i += n;
                }
                None => i += 1,
            }
        }
    }
    if whole.is_empty() {
        inside
    } else {
        whole
    }
}

/// The short phrases among `words` that stand alone on their line: likely
/// buttons, tabs and menu items, each with the box round its words, in
/// reading order, so a number can be put beside each. Running text is left
/// out: a stretch of more than [`PHRASE_WORDS`] words, and the short last
/// line under one.
pub fn pressable(words: &[Word]) -> Vec<(String, Rect)> {
    let read: Vec<&Word> = words
        .iter()
        .filter(|w| w.text.chars().any(char::is_alphanumeric))
        .collect();
    let rects: Vec<Rect> = read.iter().map(|w| w.rect).collect();
    let runs = runs(&rects);
    let boxes: Vec<Rect> = runs
        .iter()
        .map(|run| span(run.iter().map(|&w| rects[w])))
        .collect();
    let long = |i: usize| runs[i].len() > PHRASE_WORDS;
    let mut out = Vec::new();
    for (i, run) in runs.iter().enumerate() {
        let tail = (0..runs.len()).any(|above| long(above) && ends(boxes[above], boxes[i]));
        if long(i) || tail {
            continue;
        }
        let text = run
            .iter()
            .map(|&w| read[w].text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        if text.chars().count() <= PHRASE_LETTERS {
            out.push((text, boxes[i]));
        }
    }
    out
}

/// Whether `below` is the last, short line of the text that `above` is a
/// full line of: right under it and starting at the same left edge.
fn ends(above: Rect, below: Rect) -> bool {
    let h = height(below);
    below.1 > above.1 && below.1 - above.3 <= h && (below.0 - above.0).abs() <= h
}

/// A word as it is compared: its letters and digits in lower case.
fn plain(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// How many of `texts`, from the first on, the name takes up, and whether
/// they are the name exactly or only hold it. `want` is the name's words
/// and `joined` the same run together, for a name the OCR read as one word.
fn fit(texts: &[&str], want: &[String], joined: &str) -> Option<(usize, bool)> {
    let n = want.len();
    let across =
        |same: fn(&str, &str) -> bool| texts.len() >= n && (0..n).all(|i| same(texts[i], &want[i]));
    if texts[0] == joined {
        Some((1, true))
    } else if across(|text, word| text == word) {
        Some((n, true))
    } else if joined.chars().count() < 2 {
        // One letter is inside nearly every word.
        None
    } else if texts[0].contains(joined) {
        Some((1, false))
    } else if across(|text, word| text.contains(word)) {
        Some((n, false))
    } else {
        None
    }
}

fn height(r: Rect) -> i32 {
    r.3 - r.1
}

/// The box round all of `rects`.
fn span(rects: impl Iterator<Item = Rect>) -> Rect {
    rects
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
        .unwrap_or_default()
}

/// Whether two words stand on one line: each covers at least half the
/// height of the smaller, and neither is far taller, which a heading
/// beside small text would be. The boxes are tight round the letters, so
/// "on" is much lower than "Apply" and the same height can not be asked.
fn same_line(a: Rect, b: Rect) -> bool {
    let (low, high) = (height(a).min(height(b)), height(a).max(height(b)));
    let shared = a.3.min(b.3) - a.1.max(b.1);
    low > 0 && shared * 2 >= low && high <= low * 3
}

/// The words at `rects` as runs of neighbours, in reading order: lines top
/// to bottom, and each line cut where the gap is wider than a space, so
/// two buttons side by side, or two columns, are two runs. Each run holds
/// indexes into `rects`, left to right.
fn runs(rects: &[Rect]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..rects.len()).collect();
    order.sort_by_key(|&i| (rects[i].1, rects[i].0));
    // Each line with its tallest word, which says where the line is and
    // how large its letters are better than a low word like "on" does.
    let mut lines: Vec<(Rect, Vec<usize>)> = Vec::new();
    for i in order {
        let r = rects[i];
        match lines.iter_mut().find(|(tallest, _)| same_line(*tallest, r)) {
            Some((tallest, line)) => {
                if height(r) > height(*tallest) {
                    *tallest = r;
                }
                line.push(i);
            }
            None => lines.push((r, vec![i])),
        }
    }
    lines.sort_by_key(|(tallest, _)| tallest.1 + tallest.3);
    let mut out = Vec::new();
    for (tallest, mut line) in lines {
        line.sort_by_key(|&i| rects[i].0);
        let mut run: Vec<usize> = Vec::new();
        for i in line {
            // A space is well under the height of the letters, and the gap
            // between two buttons or menu items is well over it.
            let apart = run
                .last()
                .is_some_and(|&last| rects[i].0 - rects[last].2 > height(tallest));
            if apart {
                out.push(std::mem::take(&mut run));
            }
            run.push(i);
        }
        if !run.is_empty() {
            out.push(run);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A word 10 high at `left`, `top`, 7 wide a letter.
    fn word(text: &str, left: i32, top: i32) -> Word {
        Word {
            text: text.into(),
            rect: (left, top, left + 7 * text.chars().count() as i32, top + 10),
        }
    }

    /// `text` laid out as one line from `left`, a space of 4 between words.
    fn line(text: &str, left: i32, top: i32) -> Vec<Word> {
        let mut x = left;
        text.split_whitespace()
            .map(|t| {
                let w = word(t, x, top);
                x = w.rect.2 + 4;
                w
            })
            .collect()
    }

    #[test]
    fn find_is_blind_to_case_and_punctuation() {
        let words = line("Save... | &Cancel", 100, 50);
        assert_eq!(find(&words, "save"), vec![words[0].rect]);
        assert_eq!(find(&words, "CANCEL."), vec![words[2].rect]);
        assert!(find(&words, "open").is_empty());
        assert!(find(&words, " ... ").is_empty());
    }

    #[test]
    fn find_spans_a_name_of_several_words() {
        let words = line("Please Sign in, here", 10, 10);
        let at = find(&words, "sign in");
        assert_eq!(at, vec![(words[1].rect.0, 10, words[2].rect.2, 20)]);
    }

    #[test]
    fn find_does_not_join_words_far_apart_or_on_other_lines() {
        let mut words = vec![word("Sign", 10, 10), word("in", 300, 10)];
        assert!(find(&words, "sign in").is_empty());
        words = vec![word("Sign", 10, 10), word("in", 42, 30)];
        assert!(find(&words, "sign in").is_empty());
    }

    #[test]
    fn find_joins_words_of_unlike_height_on_one_line() {
        // "on" has no tall letter, so its box is lower and starts further down.
        let words = vec![
            word("Turn", 10, 10),
            Word {
                text: "on".into(),
                rect: (42, 14, 56, 20),
            },
        ];
        assert_eq!(find(&words, "turn on"), vec![(10, 10, 56, 20)]);
    }

    #[test]
    fn find_prefers_the_whole_word() {
        let words = [line("Autosave", 10, 10), line("Save", 10, 40)].concat_words();
        assert_eq!(find(&words, "save"), vec![words[1].rect]);
        let only_inside = line("Autosave", 10, 10);
        assert_eq!(find(&only_inside, "save"), vec![only_inside[0].rect]);
        assert!(find(&only_inside, "a").is_empty());
    }

    #[test]
    fn find_takes_a_name_read_as_one_word() {
        let words = line("SignIn", 10, 10);
        assert_eq!(find(&words, "sign in"), vec![words[0].rect]);
    }

    #[test]
    fn find_answers_in_reading_order() {
        let words = vec![word("OK", 200, 80), word("OK", 300, 12), word("OK", 20, 10)];
        let at = find(&words, "ok");
        assert_eq!(at, vec![words[2].rect, words[1].rect, words[0].rect]);
    }

    #[test]
    fn pressable_keeps_short_phrases_and_drops_running_text() {
        let words = [
            // A menu bar: three items a wide gap apart.
            vec![
                word("File", 10, 10),
                word("Edit", 70, 10),
                word("View", 130, 10),
            ],
            line("This is a long line of running text that says", 10, 40),
            // Its short last line, which is no button.
            line("nothing much.", 10, 54),
            line("Sign in", 10, 100),
            vec![word("|", 80, 100)],
        ]
        .concat_words();
        let got = pressable(&words);
        let names: Vec<&str> = got.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(names, ["File", "Edit", "View", "Sign in"]);
        assert_eq!(got[3].1, (10, 100, 10 + 28 + 4 + 14, 110));
    }

    #[test]
    fn pressable_drops_a_phrase_too_long_to_be_a_button() {
        let words = line("Internationalisation preferences configuration", 10, 10);
        assert!(pressable(&words).is_empty());
    }

    #[test]
    fn a_picture_is_made_to_fit_the_ocr() {
        assert_eq!(fitted(1920, 1080, 2600), (1920, 1080));
        assert_eq!(fitted(5200, 1300, 2600), (2600, 650));
        assert_eq!(fitted(100, 9000, 3000), (33, 3000));
        assert_eq!(fitted(1, 9000, 3000), (1, 3000));
    }

    #[test]
    fn a_shrunk_picture_is_the_mean_of_its_pixels() {
        // Two by two, halved: one pixel, the mean of the four.
        let pixels = [0, 0, 0, 0, 100, 0, 0, 0, 0, 40, 0, 0, 100, 40, 8, 0];
        assert_eq!(shrunk(&pixels, 2, 2, 1, 1), vec![50, 20, 2, 0]);
        // Three wide to two: no pixel is read past the row's end.
        let row = [10, 0, 0, 0, 20, 0, 0, 0, 30, 0, 0, 0];
        assert_eq!(shrunk(&row, 3, 1, 2, 1), vec![10, 0, 0, 0, 25, 0, 0, 0]);
    }

    #[test]
    fn a_box_in_the_picture_is_mapped_to_the_screen() {
        // Not shrunk: only the window's corner is added, which may be
        // left of or above the first screen.
        assert_eq!(
            to_screen((10.0, 20.0, 30.0, 8.0), (-1920, 100), (1.0, 1.0)),
            (-1910, 120, -1880, 128)
        );
        // Shrunk to half: twice as far and twice as large, rounded outward.
        assert_eq!(
            to_screen((10.5, 20.0, 30.0, 8.2), (100, 0), (2.0, 2.0)),
            (121, 40, 181, 57)
        );
    }

    /// Reads the window in front for real. Run it by name, with the window
    /// to read in front:
    /// `cargo test -p horadric --bin horadric reads_the_window_in_front -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_the_window_in_front() {
        let front =
            unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as isize;
        let began = std::time::Instant::now();
        let words = words(front, Duration::from_secs(20)).expect("the window is read");
        println!(
            "{} words in {} ms",
            words.len(),
            began.elapsed().as_millis()
        );
        for (text, at) in pressable(&words) {
            println!("{at:?} {text}");
        }
    }

    trait ConcatWords {
        fn concat_words(self) -> Vec<Word>;
    }

    impl<const N: usize> ConcatWords for [Vec<Word>; N] {
        fn concat_words(self) -> Vec<Word> {
            self.into_iter().flatten().collect()
        }
    }
}
