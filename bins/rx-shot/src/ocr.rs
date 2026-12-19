//! OCR text extraction and PII detection ("Acciones de texto" / "Tapar rápidamente") for `rx-shot`.

use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use tiny_skia::Pixmap;

#[derive(Clone, Debug, PartialEq)]
pub struct OcrWord {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text: String,
    pub line_key: (i32, i32, i32),
}

#[derive(Clone, Debug, Default)]
pub struct OcrResult {
    pub words: Vec<OcrWord>,
    pub full_text: String,
}

pub fn run_ocr(pixmap: &Pixmap) -> Result<OcrResult, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp =
        std::env::temp_dir().join(format!("rx_shot_ocr_{}_{}.png", std::process::id(), nanos));
    pixmap
        .save_png(&tmp)
        .map_err(|e| format!("Error preparando imagen OCR: {e}"))?;

    let output = Command::new("tesseract")
        .arg(&tmp)
        .arg("stdout")
        .args(["--psm", "3", "tsv"])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    let _ = std::fs::remove_file(&tmp);

    let output = match output {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("tesseract no está instalado en el sistema".to_string());
        }
        Err(e) => return Err(format!("Error ejecutando tesseract: {e}")),
    };

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("tesseract salió con {}", output.status)
        } else {
            err
        });
    }

    let tsv = String::from_utf8_lossy(&output.stdout);
    Ok(parse_tesseract_tsv(&tsv))
}

pub fn parse_tesseract_tsv(tsv: &str) -> OcrResult {
    let mut words = Vec::new();
    for (idx, line) in tsv.lines().enumerate() {
        if idx == 0 && line.starts_with("level\t") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let Ok(level) = cols[0].trim().parse::<i32>() else {
            continue;
        };
        if level != 5 {
            continue;
        }
        let Ok(block) = cols[2].trim().parse::<i32>() else {
            continue;
        };
        let Ok(par) = cols[3].trim().parse::<i32>() else {
            continue;
        };
        let Ok(line_num) = cols[4].trim().parse::<i32>() else {
            continue;
        };
        let Ok(left) = cols[6].trim().parse::<f32>() else {
            continue;
        };
        let Ok(top) = cols[7].trim().parse::<f32>() else {
            continue;
        };
        let Ok(width) = cols[8].trim().parse::<f32>() else {
            continue;
        };
        let Ok(height) = cols[9].trim().parse::<f32>() else {
            continue;
        };
        let Ok(conf) = cols[10].trim().parse::<f32>() else {
            continue;
        };
        let text = cols[11].trim();
        if conf < 20.0 || text.is_empty() || width <= 0.0 || height <= 0.0 {
            continue;
        }
        words.push(OcrWord {
            x: left,
            y: top,
            w: width,
            h: height,
            text: text.to_string(),
            line_key: (block, par, line_num),
        });
    }

    let mut full_text = String::new();
    let mut prev_line: Option<(i32, i32, i32)> = None;
    for w in &words {
        if let Some(prev) = prev_line {
            if prev != w.line_key {
                full_text.push('\n');
            } else {
                full_text.push(' ');
            }
        }
        full_text.push_str(&w.text);
        prev_line = Some(w.line_key);
    }

    OcrResult { words, full_text }
}

pub fn is_email(s: &str) -> bool {
    let trimmed =
        s.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '(' | ')' | '<' | '>' | '"' | '\''));
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.len() < 3 || domain.contains('@') {
        return false;
    }
    let Some((host, tld)) = domain.rsplit_once('.') else {
        return false;
    };
    !host.is_empty()
        && tld.len() >= 2
        && tld.chars().all(|c| c.is_ascii_alphabetic())
        && local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
}

pub fn is_phone_token(s: &str) -> bool {
    let trimmed = s.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '.' | '"' | '\''));
    if trimmed.is_empty() {
        return false;
    }
    let mut digits = 0usize;
    let mut separators = 0usize;
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            digits += 1;
        } else if matches!(ch, '+' | '-' | '(' | ')' | '.' | ' ') {
            separators += 1;
        } else {
            return false;
        }
    }
    (7..=15).contains(&digits) && (separators > 0 || digits >= 8)
}

pub fn is_card_number(s: &str) -> bool {
    let trimmed =
        s.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '.' | '"' | '\'' | '(' | ')'));
    if trimmed.is_empty() {
        return false;
    }
    let mut digits = [0u8; 20];
    let mut len = 0usize;
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() {
            if len >= 19 {
                return false;
            }
            digits[len] = ch as u8 - b'0';
            len += 1;
        } else if !matches!(ch, '-' | ' ') {
            return false;
        }
    }
    if !(13..=19).contains(&len) {
        return false;
    }
    let mut sum = 0u32;
    let mut dbl = false;
    for &d in digits[..len].iter().rev() {
        let mut v = u32::from(d);
        if dbl {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
        dbl = !dbl;
    }
    sum.is_multiple_of(10)
}

pub fn is_secret_token(s: &str) -> bool {
    let t = s.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '"' | '\'' | '(' | ')' | '`'));
    if t.len() < 16 {
        return false;
    }
    if t.starts_with("eyJ") && t.matches('.').count() >= 2 {
        return true;
    }
    const PREFIXES: [&str; 10] = [
        "sk-",
        "pk_live_",
        "sk_live_",
        "ghp_",
        "gho_",
        "github_pat_",
        "AKIA",
        "AIza",
        "xoxb-",
        "xoxp-",
    ];
    PREFIXES.iter().any(|p| t.starts_with(p))
}

pub fn format_as_table(words: &[OcrWord]) -> String {
    if words.is_empty() {
        return String::new();
    }
    let mut sorted: Vec<&OcrWord> = words.iter().collect();
    sorted.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));

    let mut rows: Vec<Vec<&OcrWord>> = Vec::new();
    for w in sorted {
        let cy = w.y + w.h * 0.5;
        let tol = (w.h * 0.55).max(8.0);
        if let Some(last_row) = rows.last_mut() {
            let ref_w = last_row[0];
            let ref_cy = ref_w.y + ref_w.h * 0.5;
            if (cy - ref_cy).abs() <= tol.max(ref_w.h * 0.55) {
                last_row.push(w);
                continue;
            }
        }
        rows.push(vec![w]);
    }

    let mut out_lines = Vec::with_capacity(rows.len());
    for mut row in rows {
        row.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut line = String::new();
        let mut prev_right = 0.0f32;
        let mut prev_h = 12.0f32;
        for (i, w) in row.iter().enumerate() {
            if i > 0 {
                let gap = w.x - prev_right;
                let col_thresh = (prev_h * 0.85).max(14.0);
                if gap > col_thresh {
                    line.push('\t');
                } else {
                    line.push(' ');
                }
            }
            line.push_str(&w.text);
            prev_right = w.x + w.w;
            prev_h = w.h.max(8.0);
        }
        out_lines.push(line);
    }
    out_lines.join("\n")
}

pub fn text_in_rect(words: &[OcrWord], rx0: f32, ry0: f32, rx1: f32, ry1: f32) -> String {
    let x0 = rx0.min(rx1);
    let x1 = rx0.max(rx1);
    let y0 = ry0.min(ry1);
    let y1 = ry0.max(ry1);

    let mut selected: Vec<&OcrWord> = words
        .iter()
        .filter(|w| {
            let cx = w.x + w.w * 0.5;
            let cy = w.y + w.h * 0.5;
            cx >= x0 && cx <= x1 && cy >= y0 && cy <= y1
        })
        .collect();
    if selected.is_empty() {
        return String::new();
    }
    selected.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));

    let mut out = String::new();
    let mut last_line: Option<(f32, f32)> = None;
    for w in selected {
        let cy = w.y + w.h * 0.5;
        let tol = (w.h * 0.55).max(8.0);
        match last_line {
            Some((prev_cy, prev_tol)) if (cy - prev_cy).abs() <= tol.max(prev_tol) => {
                out.push(' ');
            }
            Some(_) => {
                out.push('\n');
                last_line = Some((cy, tol));
            }
            None => {
                last_line = Some((cy, tol));
            }
        }
        out.push_str(&w.text);
    }
    out
}

pub fn join_without_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn has_qr_finder_pattern(pixmap: &Pixmap) -> bool {
    let w = pixmap.width() as usize;
    let h = pixmap.height() as usize;
    if w < 21 || h < 21 {
        return false;
    }
    let data = pixmap.data();
    let step_y = (h / 120).max(1);
    for y in (0..h).step_by(step_y) {
        let mut runs = [0usize; 5];
        let mut cur_black = false;
        let mut run_len = 0usize;
        for x in 0..w {
            let idx = (y * w + x) * 4;
            let lum = (u16::from(data[idx]) * 30
                + u16::from(data[idx + 1]) * 59
                + u16::from(data[idx + 2]) * 11)
                / 100;
            let is_black = lum < 128;
            if x == 0 {
                cur_black = is_black;
                run_len = 1;
                continue;
            }
            if is_black == cur_black {
                run_len += 1;
            } else {
                runs.copy_within(1..5, 0);
                runs[4] = run_len;
                // 1:1:3:1:1 black-white-black-white-black ratio ending on black
                if !cur_black && runs[0] > 0 {
                    let total = runs.iter().sum::<usize>();
                    if total >= 7 {
                        let unit = total as f32 / 7.0;
                        let tol = unit * 0.55;
                        let ok = (runs[0] as f32 - unit).abs() <= tol
                            && (runs[1] as f32 - unit).abs() <= tol
                            && (runs[2] as f32 - 3.0 * unit).abs() <= tol * 1.5
                            && (runs[3] as f32 - unit).abs() <= tol
                            && (runs[4] as f32 - unit).abs() <= tol;
                        if ok {
                            return true;
                        }
                    }
                }
                cur_black = is_black;
                run_len = 1;
            }
        }
    }
    false
}

pub fn scan_qr(pixmap: &Pixmap) -> Result<Option<String>, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("rx_shot_qr_{}_{}.png", std::process::id(), nanos));
    pixmap
        .save_png(&tmp)
        .map_err(|e| format!("Error preparando imagen QR: {e}"))?;
    let out = Command::new("zbarimg")
        .args(["--raw", "-q"])
        .arg(&tmp)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let _ = std::fs::remove_file(&tmp);

    match out {
        Ok(o) if o.status.success() => {
            let txt = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if txt.is_empty() {
                Ok(None)
            } else {
                Ok(Some(txt))
            }
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if has_qr_finder_pattern(pixmap) {
                Err("Código QR detectado — instalá zbar-tools (zbarimg) para decodificarlo".into())
            } else {
                Ok(None)
            }
        }
        Err(e) => Err(format!("Error ejecutando zbarimg: {e}")),
    }
}

pub fn copy_text_to_clipboard(text: &str) {
    use std::io::Write;
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        if let Ok(mut child) = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return;
        }
    }
    if std::env::var_os("DISPLAY").is_some() {
        if let Ok(mut child) = Command::new("xclip")
            .args(["-selection", "clipboard"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tesseract_tsv_and_filters_low_confidence() {
        let sample = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
4\t1\t1\t1\t1\t0\t10\t20\t200\t30\t-1\t
5\t1\t1\t1\t1\t1\t10\t20\t50\t18\t95\tHola
5\t1\t1\t1\t1\t2\t68\t20\t60\t18\t88\tmundo
5\t1\t1\t1\t2\t1\t10\t45\t90\t18\t91\tuser@example.com
5\t1\t1\t1\t2\t2\t110\t45\t40\t18\t12\tnoise
";
        let res = parse_tesseract_tsv(sample);
        assert_eq!(res.words.len(), 3);
        assert_eq!(res.full_text, "Hola mundo\nuser@example.com");
    }

    #[test]
    fn detects_emails_and_phones_without_false_positives() {
        assert!(is_email("soporte@arenade.org"));
        assert!(is_email("(admin+test@sub.dominio.py),"));
        assert!(!is_email("no-es-correo"));
        assert!(!is_email("@missing.com"));

        assert!(is_phone_token("+595-981-123456"));
        assert!(is_phone_token("(021)555-8899"));
        assert!(is_phone_token("0981123456"));
        assert!(!is_phone_token("1234"));
        assert!(!is_phone_token("abc1234567"));
    }

    #[test]
    fn formats_table_with_tabs_and_extracts_rect() {
        let words = vec![
            OcrWord {
                text: "Nombre".into(),
                x: 10.0,
                y: 10.0,
                w: 40.0,
                h: 14.0,
                line_key: (1, 1, 1),
            },
            OcrWord {
                text: "Edad".into(),
                x: 120.0,
                y: 10.0,
                w: 30.0,
                h: 14.0,
                line_key: (1, 1, 1),
            },
            OcrWord {
                text: "Ana".into(),
                x: 10.0,
                y: 34.0,
                w: 24.0,
                h: 14.0,
                line_key: (1, 1, 2),
            },
            OcrWord {
                text: "30".into(),
                x: 120.0,
                y: 34.0,
                w: 18.0,
                h: 14.0,
                line_key: (1, 1, 2),
            },
        ];
        assert_eq!(format_as_table(&words), "Nombre\tEdad\nAna\t30");
        assert_eq!(text_in_rect(&words, 0.0, 0.0, 80.0, 50.0), "Nombre\nAna");
    }

    #[test]
    fn detects_luhn_cards_and_secret_tokens() {
        assert!(is_card_number("4532-0151-1283-0366"));
        assert!(!is_card_number("4532-0151-1283-0367"));
        assert!(!is_card_number("123456"));

        assert!(is_secret_token("ghp_1234567890abcdef1234"));
        assert!(is_secret_token("sk-proj-1234567890abcdef"));
        assert!(is_secret_token("eyJhbGciOiJIUzI1NiJ9.abc.def"));
        assert!(!is_secret_token("normal_word_12345678"));
    }

    #[test]
    fn joins_text_without_newlines() {
        assert_eq!(
            join_without_newlines("Hola\nmundo   cruel\n\t2026"),
            "Hola mundo cruel 2026"
        );
    }
}
