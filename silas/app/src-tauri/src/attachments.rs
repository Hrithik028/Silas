use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use silas_core::{model::Attachment, sealed};

use crate::state::new_id;

/// The largest file a message can carry.
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
/// The most text kept from one file for the model.
pub const MAX_TEXT_BYTES: usize = 48 * 1024;

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("attachments")
}

fn mime_of(name: &str) -> &'static str {
    let extension = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" | "xlsm" | "xltx" | "xltm" | "xlsb" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xls" | "xlt" => "application/vnd.ms-excel",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "csv" => "text/csv",
        "json" => "application/json",
        "md" | "markdown" => "text/markdown",
        "html" | "htm" => "text/html",
        "txt" | "log" | "xml" | "yaml" | "yml" | "toml" | "ini" | "tsv" | "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "java" | "c"
        | "cpp" | "h" | "cs" | "go" | "rb" | "php" | "sql" | "sh" | "ps1" | "css" | "svelte" | "vue" => "text/plain",
        _ => "application/octet-stream",
    }
}

fn clip(mut text: String) -> String {
    if text.len() > MAX_TEXT_BYTES {
        let mut end = MAX_TEXT_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[The rest of this file was cut to fit.]");
    }
    text
}

fn docx_text(path: &Path) -> Result<String> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let mut xml = String::new();
    archive.by_name("word/document.xml").context("This Word file has no document body.")?.read_to_string(&mut xml)?;
    let mut text = String::new();
    let mut rest = xml.as_str();
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else { break };
        let tag = &rest[start + 1..start + end];
        if tag == "/w:p" || tag.starts_with("w:br") {
            text.push('\n');
        } else if tag.starts_with("w:tab") && !tag.starts_with("w:tabs") {
            text.push('\t');
        }
        rest = &rest[start + end + 1..];
    }
    Ok(unescape(&text))
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn cell_text(cell: &calamine::Data) -> String {
    use calamine::Data;
    let text = match cell {
        Data::DateTime(value) if value.is_duration() => value.as_duration().map(|d| {
            let seconds = d.num_seconds();
            format!("{}:{:02}:{:02}", seconds / 3600, seconds % 3600 / 60, seconds % 60)
        }),
        Data::DateTime(value) => value.as_datetime().map(|at| {
            if at.time() == chrono::NaiveTime::MIN {
                at.format("%Y-%m-%d").to_string()
            } else {
                at.format("%Y-%m-%d %H:%M").to_string()
            }
        }),
        _ => None,
    };
    text.unwrap_or_else(|| cell.to_string()).replace(['\t', '\n', '\r'], " ")
}

fn workbook_text(bytes: Vec<u8>) -> Result<String> {
    use calamine::{open_workbook_auto_from_rs, Reader};
    let mut workbook = open_workbook_auto_from_rs(std::io::Cursor::new(bytes))?;
    let sheets: Vec<(String, calamine::Range<calamine::Data>)> =
        workbook.sheet_names().into_iter().filter_map(|name| workbook.worksheet_range(&name).ok().map(|range| (name, range))).collect();
    ensure!(!sheets.is_empty(), "This spreadsheet has no sheets that could be read.");
    let mut text = String::new();
    if sheets.len() > 1 {
        let listed: Vec<String> = sheets.iter().map(|(name, range)| format!("{name} ({} rows)", range.height())).collect();
        text.push_str(&format!("Sheets: {}\n\n", listed.join(", ")));
    }
    let share = MAX_TEXT_BYTES / sheets.len();
    for (name, range) in &sheets {
        let start = text.len();
        text.push_str(&format!("## {name}\n"));
        for row in range.rows() {
            let mut cells: Vec<String> = row.iter().map(cell_text).collect();
            while cells.last().is_some_and(|c| c.trim().is_empty()) {
                cells.pop();
            }
            if cells.is_empty() {
                continue;
            }
            if text.len() - start > share {
                text.push_str("[More rows in this sheet were cut to fit.]\n");
                break;
            }
            text.push_str(&cells.join("\t"));
            text.push('\n');
        }
        text.push('\n');
    }
    Ok(text)
}

/// Spreadsheet text, whatever the file's extension says: web exports often save an HTML or CSV table as .xls.
fn sheet_text(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).context("Could not open this spreadsheet.")?;
    let workbook_error = match workbook_text(bytes.clone()) {
        Ok(text) => return Ok(text),
        Err(error) => error,
    };
    if is_encrypted_office_file(&bytes) {
        bail!("This spreadsheet is password-protected.");
    }
    let Ok(plain) = String::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes).to_vec()) else {
        return Err(workbook_error.context("Could not read this spreadsheet."));
    };
    Ok(if plain.to_ascii_lowercase().contains("<table") { html_table_text(&plain) } else { plain })
}

fn is_encrypted_office_file(bytes: &[u8]) -> bool {
    const OLE_MAGIC: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
    let marker: Vec<u8> = "EncryptionInfo".encode_utf16().flat_map(u16::to_le_bytes).collect();
    bytes.starts_with(OLE_MAGIC) && bytes.windows(marker.len()).any(|w| w == marker.as_slice())
}

fn html_table_text(html: &str) -> String {
    let mut text = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start].replace(['\t', '\n', '\r'], " "));
        let Some(end) = rest[start..].find('>') else { break };
        let tag = rest[start + 1..start + end].trim().to_ascii_lowercase();
        if tag.starts_with("/tr") || tag.starts_with("br") {
            text.push('\n');
        } else if tag.starts_with("/td") || tag.starts_with("/th") {
            text.push('\t');
        }
        rest = &rest[start + end + 1..];
    }
    let text = unescape(&text.replace("&nbsp;", " "));
    text.lines().map(|line| line.trim().trim_end_matches('\t')).filter(|line| !line.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

/// The text a model reads from a file, or `None` when it has no readable text.
pub fn extract_text(path: &Path, mime: &str) -> Option<String> {
    let text = match mime {
        "application/pdf" => pdf_extract::extract_text(path).ok(),
        m if m.ends_with("wordprocessingml.document") => docx_text(path).ok(),
        m if m.contains("spreadsheet") || m == "application/vnd.ms-excel" => sheet_text(path).ok(),
        m if m.starts_with("text/") || m == "application/json" => std::fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
        _ => None,
    }?;
    let text = text.trim();
    (!text.is_empty()).then(|| clip(text.to_owned()))
}

/// A file's name and text as a tool result, or a note that its contents cannot be read.
pub fn read_file(path: &Path) -> Result<String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("File");
    ensure!(path.is_file(), "File is no longer available.");
    Ok(match extract_text(path, mime_of(name)) {
        Some(text) => format!("{name}\n\n{text}"),
        None => format!("File reference: {name} (contents not included)"),
    })
}

fn safe_name(name: &str) -> String {
    let base = Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or("");
    let cleaned: String = base.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let cleaned = cleaned.trim().trim_matches('.').to_owned();
    if cleaned.is_empty() {
        "file".to_owned()
    } else {
        cleaned.chars().take(120).collect()
    }
}

fn store(data_dir: &Path, name: &str, write: impl FnOnce(&Path) -> Result<u64>) -> Result<Attachment> {
    let id = new_id();
    let name = safe_name(name);
    let dir = folder(data_dir).join(&id);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(&name);
    let size = write(&path)?;
    let mime = mime_of(&name).to_owned();
    let text = extract_text(&path, &mime);
    sealed::seal_file(&path).context("Encrypt the attached file")?;
    Ok(Attachment { id, name, path: path.to_string_lossy().into_owned(), mime, size, text })
}

/// Copies a file the person picked into the app's attachments folder.
pub fn add_file(data_dir: &Path, source: &Path) -> Result<Attachment> {
    let meta = std::fs::metadata(source).context("This file is no longer available.")?;
    ensure!(meta.is_file(), "Choose a file, not a folder.");
    ensure!(meta.len() <= MAX_FILE_BYTES, "Choose a file of 25 MB or less.");
    let name = source.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_owned();
    store(data_dir, &name, |path| Ok(std::fs::copy(source, path)?))
}

/// Saves a pasted file, sent as base64 by the window.
pub fn add_pasted(data_dir: &Path, name: &str, base64: &str) -> Result<Attachment> {
    add_bytes(data_dir, name, &STANDARD.decode(base64.trim()).context("The pasted file could not be read.")?)
}

pub fn add_bytes(data_dir: &Path, name: &str, bytes: &[u8]) -> Result<Attachment> {
    ensure!(!bytes.is_empty(), "This file is empty.");
    ensure!(bytes.len() as u64 <= MAX_FILE_BYTES, "Send a file of 25 MB or less.");
    store(data_dir, name, |path| {
        std::fs::write(path, bytes)?;
        Ok(bytes.len() as u64)
    })
}

/// The stored copy of an attachment, only inside the app's attachments folder.
pub fn stored_path(data_dir: &Path, path: &str) -> Result<PathBuf> {
    let root = folder(data_dir).canonicalize().context("No attachments are stored yet.")?;
    let path = Path::new(path).canonicalize().context("This attachment is no longer available.")?;
    if !path.starts_with(&root) {
        bail!("This file is not an attachment.");
    }
    Ok(path)
}

/// An image attachment as a data URL, for showing it in the chat.
pub fn image_data_url(data_dir: &Path, path: &str) -> Result<String> {
    let path = stored_path(data_dir, path)?;
    let mime = mime_of(&path.to_string_lossy());
    ensure!(mime.starts_with("image/"), "This attachment is not an image.");
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(sealed::read_file(&path)?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn picked_text_files_are_copied_and_read_and_names_are_made_safe() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("notes.md");
        std::fs::write(&source, "# Plan\nApply to Acme").unwrap();
        let added = add_file(dir.path(), &source).unwrap();
        assert_eq!((added.name.as_str(), added.mime.as_str(), added.size), ("notes.md", "text/markdown", 20));
        assert_eq!(added.text.as_deref(), Some("# Plan\nApply to Acme"));
        assert!(Path::new(&added.path).starts_with(folder(dir.path())));
        assert_eq!(safe_name("../../evil:name?.txt"), "evil_name_.txt");
        assert_eq!(safe_name(""), "file");
    }

    #[test]
    fn pasted_images_are_saved_without_text_and_shown_only_from_the_attachments_folder() {
        let dir = tempfile::tempdir().unwrap();
        let png = STANDARD.encode([0x89, b'P', b'N', b'G']);
        let image = add_pasted(dir.path(), "Pasted image.png", &png).unwrap();
        assert!(image.is_image());
        assert_eq!(image.text, None);
        assert_eq!(image_data_url(dir.path(), &image.path).unwrap(), format!("data:image/png;base64,{png}"));
        let outside = dir.path().join("secret.png");
        std::fs::write(&outside, b"x").unwrap();
        assert!(image_data_url(dir.path(), &outside.to_string_lossy()).is_err());
        assert!(add_pasted(dir.path(), "x.png", "not base64!").is_err());
    }

    #[test]
    fn library_files_read_as_text_or_as_a_reference() {
        let dir = tempfile::tempdir().unwrap();
        let page = dir.path().join("tasks.MD");
        let binary = dir.path().join("photo.raw");
        std::fs::write(&page, "Review notes").unwrap();
        std::fs::write(&binary, [0xff]).unwrap();
        assert_eq!(read_file(&page).unwrap(), "tasks.MD\n\nReview notes");
        assert!(read_file(&binary).unwrap().contains("contents not included"));
        assert!(read_file(&dir.path().join("gone.txt")).is_err());
    }

    #[test]
    fn word_and_long_files_become_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cv.docx");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zip.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(br#"<w:document><w:body><w:p><w:r><w:t>Data &amp; AI</w:t></w:r></w:p><w:p><w:r><w:t>Sydney</w:t></w:r></w:p></w:body></w:document>"#).unwrap();
        zip.finish().unwrap();
        assert_eq!(extract_text(&path, mime_of("cv.docx")).as_deref(), Some("Data & AI\nSydney"));

        let long = dir.path().join("long.txt");
        std::fs::write(&long, "a".repeat(MAX_TEXT_BYTES + 10)).unwrap();
        let text = extract_text(&long, "text/plain").unwrap();
        assert!(text.len() < MAX_TEXT_BYTES + 100 && text.ends_with("cut to fit.]"));
        assert_eq!(extract_text(&long, "application/octet-stream"), None);
    }

    fn workbook(path: &Path, sheets: &[(&str, &str)]) {
        let options = zip::write::SimpleFileOptions::default();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let mut entries = vec![(
            "[Content_Types].xml".to_owned(),
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#.to_owned(),
        ), (
            "xl/styles.xml".to_owned(),
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="14" applyNumberFormat="1"/></cellXfs></styleSheet>"#.to_owned(),
        )];
        let mut listed = String::new();
        let mut links = String::new();
        for (n, (name, rows)) in sheets.iter().enumerate() {
            let n = n + 1;
            listed.push_str(&format!(r#"<sheet name="{name}" sheetId="{n}" r:id="rId{n}"/>"#));
            links.push_str(&format!(r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#));
            entries.push((format!("xl/worksheets/sheet{n}.xml"), format!(r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{rows}</sheetData></worksheet>"#)));
        }
        entries.push(("xl/workbook.xml".to_owned(), format!(r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{listed}</sheets></workbook>"#)));
        entries.push(("xl/_rels/workbook.xml.rels".to_owned(), format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{links}</Relationships>"#)));
        entries.push(("_rels/.rels".to_owned(), r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.to_owned()));
        for (name, body) in entries {
            zip.start_file(name, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    const JOBS: &str = r#"<row r="1"><c r="A1" t="inlineStr"><is><t>Company</t></is></c><c r="B1" t="inlineStr"><is><t>Applied</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Acme</t></is></c><c r="B2" s="1"><v>46357</v></c><c r="F2" t="inlineStr"><is><t></t></is></c></row>"#;

    #[test]
    fn spreadsheets_read_dates_as_dates_and_drop_trailing_empty_cells() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs.xlsx");
        workbook(&path, &[("Jobs", JOBS)]);
        assert_eq!(extract_text(&path, mime_of("jobs.xlsx")).as_deref(), Some("## Jobs\nCompany\tApplied\nAcme\t2026-12-01"));
    }

    #[test]
    fn spreadsheets_open_by_their_contents_not_their_extension() {
        let dir = tempfile::tempdir().unwrap();
        let renamed = dir.path().join("jobs.xls");
        workbook(&renamed, &[("Jobs", JOBS)]);
        assert!(extract_text(&renamed, mime_of("jobs.xls")).unwrap().contains("Acme\t2026-12-01"));

        let html = dir.path().join("export.xls");
        std::fs::write(&html, "<html><body><table><tr><th>Company</th><th>Status</th></tr>\n<tr><td>Acme &amp; Co</td><td>Applied</td></tr></table></body></html>").unwrap();
        assert_eq!(extract_text(&html, mime_of("export.xls")).as_deref(), Some("Company\tStatus\nAcme & Co\tApplied"));

        let csv = dir.path().join("export.xlsx");
        std::fs::write(&csv, "\u{feff}Company,Status\nAcme,Applied\n").unwrap();
        assert_eq!(extract_text(&csv, mime_of("export.xlsx")).as_deref(), Some("Company,Status\nAcme,Applied"));

        let mut locked = vec![0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
        locked.extend("EncryptionInfo".encode_utf16().flat_map(u16::to_le_bytes));
        let locked_path = dir.path().join("locked.xlsx");
        std::fs::write(&locked_path, &locked).unwrap();
        assert!(sheet_text(&locked_path).unwrap_err().to_string().contains("password-protected"));
    }

    #[test]
    fn every_sheet_of_a_long_workbook_gets_a_share_of_the_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.xlsx");
        let long: String = (1..=4000).map(|n| format!(r#"<row r="{n}"><c r="A{n}"><v>{n}</v></c><c r="B{n}" t="inlineStr"><is><t>a long enough row of text</t></is></c></row>"#)).collect();
        workbook(&path, &[("Log", &long), ("Summary", JOBS)]);
        let text = extract_text(&path, mime_of("book.xlsx")).unwrap();
        assert!(text.starts_with("Sheets: Log (4000 rows), Summary (2 rows)"), "{}", &text[..80]);
        assert!(text.contains("[More rows in this sheet were cut to fit.]") && text.contains("## Summary\nCompany\tApplied\nAcme\t2026-12-01"));
    }
}
