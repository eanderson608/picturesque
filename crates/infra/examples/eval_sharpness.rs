//! Compares the stored sharpness scores with the edge-width measure of
//! `picturesque_core::sharpness`, on fully decoded RAW files.
//!
//!     cargo run --release -p picturesque-infra --example eval_sharpness -- \
//!         <catalog.sqlite> <report.csv> [name-part ...]
//!
//! The catalog is opened read-only and the RAW files are only read. One row
//! per RAW photo is appended to the report; photos already in it are skipped,
//! so an interrupted run can be continued. With name parts, only files whose
//! path contains one of them are measured.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use picturesque_app::ports::pixels::PixelLoader;
use picturesque_core::pixels::RgbImage;
use picturesque_core::sharpness::{face_edge_width, face_score, frame_edge_width, frame_score};
use picturesque_infra::images::VipsPixels;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

/// Faces with a shorter side below this many pixels are passers-by.
const MIN_FACE: f64 = 250.0;
const WORKERS: usize = 8;
const HEADER: &str = "path,width,height,series,group,old_sharpness,old_variance,old_face,\
                      new_detail,new_detail_width,new_face,new_face_width,error";

/// One RAW photo of the catalog, with its stored results.
struct Job {
    path: String,
    series: Option<i64>,
    group: Option<i64>,
    technical: Value,
    /// The largest stored face.
    face: Option<Value>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [catalog, report, only @ ..] = args.as_slice() else {
        return Err("usage: eval_sharpness <catalog.sqlite> <report.csv> [name-part ...]".into());
    };
    let (root, mut jobs) = read_catalog(Path::new(catalog))?;
    let done = measured(Path::new(report));
    jobs.retain(|j| {
        !done.contains(&j.path) && (only.is_empty() || only.iter().any(|o| j.path.contains(o)))
    });

    let mut file = OpenOptions::new().create(true).append(true).open(report)?;
    if file.metadata()?.len() == 0 {
        writeln!(file, "{HEADER}")?;
    }
    println!("{} RAW photos to measure", jobs.len());
    run(&root, &jobs, file);
    Ok(())
}

fn run(root: &Path, jobs: &[Job], report: File) {
    let (next, report) = (AtomicUsize::new(0), Mutex::new((report, 0usize)));
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let row = measure(root, job);
                    let Ok(mut out) = report.lock() else { return };
                    if let Err(e) = writeln!(out.0, "{row}") {
                        eprintln!("cannot write the report: {e}");
                        return;
                    }
                    out.1 += 1;
                    if out.1.is_multiple_of(100) {
                        println!("{} / {}", out.1, jobs.len());
                    }
                }
            });
        }
    });
}

fn measure(root: &Path, job: &Job) -> String {
    let old = |key: &str| job.technical.get(key).and_then(Value::as_f64);
    let old_face = job.face.as_ref().and_then(|f| f["sharpness"].as_f64());
    let image = VipsPixels.load(&root.join(&job.path), 1 << 20);
    let (size, new, error) = match image {
        Ok(image) => {
            let detail = frame_edge_width(&image);
            let face = job.face.as_ref().and_then(|f| face_width(&image, f));
            let new = [
                Some(frame_score(detail)),
                detail,
                face.map(|w| face_score(Some(w))),
                face,
            ];
            ((image.width(), image.height()), new, String::new())
        }
        Err(e) => ((0, 0), [None; 4], e.replace([',', '\n', '\r'], " ")),
    };
    let number = |v: Option<f64>| v.map_or_else(String::new, |v| format!("{v:.3}"));
    let [detail, detail_width, face, face_width] = new.map(|v| number(v.map(f64::from)));
    format!(
        "{},{},{},{},{},{},{},{},{detail},{detail_width},{face},{face_width},{error}",
        job.path,
        size.0,
        size.1,
        job.series.map_or_else(String::new, |v| v.to_string()),
        job.group.map_or_else(String::new, |v| v.to_string()),
        number(old("sharpness")),
        number(old("laplacian_variance")),
        number(old_face),
    )
}

/// The worse of the whole face box and its middle (eyes to mouth): a box
/// corner can hold crisp background behind a blurred face. `None` for faces
/// too small to matter.
fn face_width(image: &RgbImage, face: &Value) -> Option<f32> {
    let get = |key: &str| face[key].as_f64();
    let (iw, ih) = (f64::from(image.width()), f64::from(image.height()));
    let (x, y) = (get("x")? * iw, get("y")? * ih);
    let (w, h) = (get("width")? * iw, get("height")? * ih);
    if w.min(h) < MIN_FACE {
        return None;
    }
    let crop = |x: f64, y: f64, w: f64, h: f64| {
        image.crop(x.max(0.0) as u32, y.max(0.0) as u32, w as u32, h as u32)
    };
    let boxes = [
        crop(x, y, w, h),
        crop(x + 0.15 * w, y + 0.2 * h, 0.7 * w, 0.7 * h),
    ];
    // An unjudgeable crop counts as completely blurred.
    let widths = boxes.map(|b| face_edge_width(&b).unwrap_or(9.5));
    Some(widths[0].max(widths[1]))
}

fn read_catalog(path: &Path) -> Result<(PathBuf, Vec<Job>), Box<dyn std::error::Error>> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let settings: String = db.query_row(
        "SELECT value FROM setting WHERE json_extract(value, '$.library_root') IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let root = serde_json::from_str::<Value>(&settings)?["library_root"]
        .as_str()
        .map(PathBuf::from)
        .ok_or("no library folder in the settings")?;

    let mut query = db.prepare(
        "SELECT a.path, m.series_id, m.leaf_id, t.result, f.result
         FROM asset a
         LEFT JOIN series_member m ON m.photo_id = a.photo_id
         LEFT JOIN analysis t ON t.photo_id = a.photo_id AND t.analyzer = 'technical'
         LEFT JOIN analysis f ON f.photo_id = a.photo_id AND f.analyzer = 'faces'
         WHERE a.role = 'raw'
         ORDER BY a.path",
    )?;
    let parse = |text: Option<String>| -> Value {
        text.and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    };
    let jobs = query
        .query_map([], |r| {
            let faces = parse(r.get(4)?);
            let area = |f: &Value| {
                f["width"].as_f64().unwrap_or(0.0) * f["height"].as_f64().unwrap_or(0.0)
            };
            let largest = faces["faces"]
                .as_array()
                .and_then(|all| all.iter().max_by(|a, b| area(a).total_cmp(&area(b))));
            Ok(Job {
                path: r.get(0)?,
                series: r.get(1)?,
                group: r.get(2)?,
                technical: parse(r.get(3)?),
                face: largest.cloned(),
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok((root, jobs))
}

/// Paths already in the report.
fn measured(report: &Path) -> HashSet<String> {
    std::fs::read_to_string(report)
        .unwrap_or_default()
        .lines()
        .skip(1)
        .filter_map(|l| l.split(',').next().map(str::to_owned))
        .collect()
}
