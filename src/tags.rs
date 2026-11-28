//! Ανάγνωση/εγγραφή tags. Η εγγραφή αγγίζει ΜΟΝΟ το genre και χρησιμοποιεί τα
//! "native" tags του lofty (ID3v2 / Vorbis comments), ώστε BPM, key, cover και
//! όλα τα υπόλοιπα frames/comments να μένουν όπως ήταν.
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::flac::FlacFile;
use lofty::mpeg::MpegFile;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use std::fs::OpenOptions;
use std::io::Seek;
use std::path::{Path, PathBuf};

#[derive(Default, Clone)]
pub struct Track {
    pub path: PathBuf,
    pub rel: String,
    pub flac: bool,
    pub artist: String,
    pub title: String,
    pub genres: Vec<String>,
    pub bpm: String,
    pub bpm_n: f32,
    pub key: String,
    pub cover: bool,
    pub err: Option<String>,
    // υπολογίζονται από την εφαρμογή
    pub new_genres: Vec<String>,
    pub changed: bool,
    pub hay: String,
}

fn split_genres<'a>(it: impl Iterator<Item = &'a str>) -> Vec<String> {
    it.flat_map(|s| s.split(';'))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn read_track(path: &Path, root: &Path) -> Track {
    let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let flac = path.extension().map_or(false, |e| e.eq_ignore_ascii_case("flac"));
    let mut t = Track { path: path.to_path_buf(), rel, flac, ..Default::default() };
    let res = Probe::open(path)
        .map_err(|e| e.to_string())
        .and_then(|p| p.options(ParseOptions::new().read_properties(false)).read().map_err(|e| e.to_string()));
    match res {
        Ok(tf) => {
            if let Some(tag) = tf.primary_tag().or_else(|| tf.first_tag()) {
                t.artist = tag.artist().map(|s| s.to_string()).unwrap_or_default();
                t.title = tag.title().map(|s| s.to_string()).unwrap_or_default();
                t.genres = split_genres(tag.get_strings(&ItemKey::Genre));
                t.bpm = tag
                    .get_string(&ItemKey::IntegerBpm)
                    .or_else(|| tag.get_string(&ItemKey::Bpm))
                    .unwrap_or("")
                    .to_string();
                t.bpm_n = t.bpm.trim().parse().unwrap_or(0.0);
                t.key = tag.get_string(&ItemKey::InitialKey).unwrap_or("").to_string();
                t.cover = tag.picture_count() > 0;
            }
        }
        Err(e) => t.err = Some(e),
    }
    t
}

pub fn write_genres(t: &Track, genres: &[String]) -> Result<(), String> {
    let s = |e: lofty::error::LoftyError| e.to_string();
    let mut f = OpenOptions::new().read(true).write(true).open(&t.path).map_err(|e| e.to_string())?;
    let po = ParseOptions::new().read_properties(false);
    if t.flac {
        let mut m = FlacFile::read_from(&mut f, po).map_err(s)?;
        let vc = m.vorbis_comments_mut().ok_or("δεν υπάρχουν Vorbis comments")?;
        let _: Vec<String> = vc.remove("GENRE").collect();
        for g in genres {
            vc.push("GENRE".to_string(), g.clone());
        }
        f.rewind().map_err(|e| e.to_string())?;
        m.save_to(&mut f, WriteOptions::default()).map_err(s)
    } else {
        let mut m = MpegFile::read_from(&mut f, po).map_err(s)?;
        let tag = m.id3v2_mut().ok_or("δεν υπάρχει ID3v2 tag")?;
        if genres.is_empty() {
            tag.remove_genre();
        } else {
            tag.set_genre(genres.join("; "));
        }
        f.rewind().map_err(|e| e.to_string())?;
        m.save_to(&mut f, WriteOptions::default()).map_err(s)
    }
}
