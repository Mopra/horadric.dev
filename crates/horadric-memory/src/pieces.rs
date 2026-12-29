//! Speech of any length written in pieces, so nobody is cut off for
//! talking long. A model's time and memory grow faster than the sound it
//! is given, and Whisper reads 30 seconds at most, cutting a word where
//! they end. So long speech is cut into pieces, each at the quietest
//! moment near its end, which is a gap between words.
//!
//! Where a piece ends depends only on the sound up to there, so speech
//! still going on is cut the same way each time it is written. [`Kept`]
//! holds the words of the pieces already written, and only what came
//! since is written again: the wait after ten minutes of speech is the
//! wait after half a minute.

use std::hash::{DefaultHasher, Hash, Hasher};

use crate::speech::SAMPLE_RATE;

/// The longest piece: under Whisper's 30 seconds with room for the
/// silence it is given after the speech.
pub const LONGEST: usize = 28 * SAMPLE_RATE;

/// The least left after a cut: a sliver gives a model too little to hear.
const LEAST_LEFT: usize = SAMPLE_RATE;

/// Loudness is judged in steps this long, over a stretch of [`GAP`] of
/// them: 200 ms, longer than the closure inside a word.
const STEP: usize = SAMPLE_RATE / 50;
const GAP: usize = 10;

/// Where the first piece of `pcm` ends, None when it is one piece whole.
pub fn cut(pcm: &[f32]) -> Option<usize> {
    if pcm.len() <= LONGEST {
        return None;
    }
    let from = LONGEST / 2;
    let steps: Vec<f32> = pcm[from..LONGEST - LEAST_LEFT]
        .as_chunks::<STEP>()
        .0
        .iter()
        .map(|c| c.iter().map(|s| s * s).sum())
        .collect();
    let quietest = steps
        .windows(GAP)
        .map(|w| w.iter().sum::<f32>())
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or(0, |(at, _)| at);
    Some(from + (quietest + GAP / 2) * STEP)
}

/// The words of the pieces written so far of the speech going on.
#[derive(Default)]
pub struct Kept(Vec<(u64, String)>);

impl Kept {
    /// What was said in `pcm`, each piece written by `hear` unless its
    /// words are here already. Pieces of other speech are let go.
    pub fn write(
        &mut self,
        pcm: &[f32],
        mut hear: impl FnMut(&[f32]) -> Result<String, String>,
    ) -> Result<String, String> {
        let mut rest = pcm;
        let mut used = Vec::new();
        while let Some(at) = cut(rest) {
            let (piece, after) = rest.split_at(at);
            used.push(self.add(piece, &mut hear)?);
            rest = after;
        }
        self.0.retain(|(k, _)| used.contains(k));
        let last = hear(rest)?;
        let all = used
            .iter()
            .filter_map(|k| self.0.iter().find(|(kept, _)| kept == k))
            .map(|(_, text)| text.trim())
            .chain([last.trim()])
            .filter(|t| !t.is_empty());
        Ok(all.collect::<Vec<_>>().join(" "))
    }

    /// Writes one whole piece ahead of the rest, while the human still
    /// speaks. Its key.
    pub fn add(
        &mut self,
        piece: &[f32],
        mut hear: impl FnMut(&[f32]) -> Result<String, String>,
    ) -> Result<u64, String> {
        let mut h = DefaultHasher::new();
        piece.len().hash(&mut h);
        piece.iter().for_each(|s| s.to_bits().hash(&mut h));
        let key = h.finish();
        if !self.0.iter().any(|(k, _)| *k == key) {
            self.0.push((key, hear(piece)?));
        }
        Ok(key)
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` words of 400 ms with 200 ms of quiet after each, every word at
    /// a loudness of its own so it is told from the others.
    fn words(n: usize) -> Vec<f32> {
        (0..n)
            .flat_map(|i| {
                let loud = 0.1 + i as f32 * 0.0001;
                [vec![loud; 6_400], vec![0.0; 3_200]].concat()
            })
            .collect()
    }

    /// Names each word it hears, a cut one as "half".
    fn hear(pcm: &[f32]) -> Result<String, String> {
        Ok(pcm
            .chunk_by(|a, b| a == b)
            .filter(|run| run[0] > 0.0)
            .map(|run| match run.len() {
                6_400 => format!("w{}", ((run[0] - 0.1) * 10_000.0).round()),
                _ => "half".to_string(),
            })
            .collect::<Vec<_>>()
            .join(" "))
    }

    fn all(n: usize) -> String {
        (0..n)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn ten_minutes_of_speech_come_through_whole() {
        let mut longest = 0;
        let said = Kept::default().write(&words(1000), |p| {
            longest = longest.max(p.len());
            hear(p)
        });
        assert_eq!(said.unwrap(), all(1000));
        assert!(longest <= LONGEST);
    }

    #[test]
    fn speech_going_on_writes_only_what_is_new() {
        let speech = words(500);
        let mut kept = Kept::default();
        let mut heard = 0;
        for end in (SAMPLE_RATE * 5..speech.len()).step_by(SAMPLE_RATE * 5) {
            kept.write(&speech[..end], hear).unwrap();
        }
        let said = kept.write(&speech, |p| {
            heard += p.len();
            hear(p)
        });
        assert_eq!(said.unwrap(), all(500));
        assert!(heard <= 2 * LONGEST, "{heard}");
    }

    #[test]
    fn pieces_written_ahead_are_the_ones_the_whole_is_cut_in() {
        let speech = words(300);
        let mut kept = Kept::default();
        let mut from = 0;
        while let Some(at) = cut(&speech[from..]) {
            kept.add(&speech[from..from + at], hear).unwrap();
            from += at;
        }
        let mut runs = 0;
        let said = kept.write(&speech, |p| {
            runs += 1;
            hear(p)
        });
        assert_eq!((said.unwrap(), runs), (all(300), 1));
    }
}
