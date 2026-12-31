use desk_core::{format_recovery_key, normalize_recovery_key};

fn escape_pdf_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            _ => out.push(' '),
        }
    }
    out
}

/// Generates a crisp, self-contained A4 PDF 1.4 Recovery Certificate using zero external crates.
/// Built-in Helvetica & Courier fonts ensure 100% compatibility across Windows, macOS, Linux & mobile.
pub fn build_recovery_pdf(alias: &str, device_id_formatted: &str, recovery_key: &str) -> Vec<u8> {
    let clean = normalize_recovery_key(recovery_key);
    let grouped = format_recovery_key(&clean);
    let parts: Vec<&str> = clean
        .as_bytes()
        .chunks(16)
        .map(|ch| std::str::from_utf8(ch).unwrap_or_default())
        .collect();

    let p0 = escape_pdf_str(parts.first().copied().unwrap_or(""));
    let p1 = escape_pdf_str(parts.get(1).copied().unwrap_or(""));
    let p2 = escape_pdf_str(parts.get(2).copied().unwrap_or(""));
    let p3 = escape_pdf_str(parts.get(3).copied().unwrap_or(""));
    let esc_alias = escape_pdf_str(alias);
    let esc_id = escape_pdf_str(device_id_formatted);
    let esc_grouped = escape_pdf_str(&grouped);

    let stream = format!(
        "\
q
% Page background subtle tint
0.97 0.98 0.99 rg 0 0 595 842 re f

% Deep navy header banner
0.04 0.06 0.11 rg 0 706 595 136 re f
% Sky-blue accent rule under header
0.22 0.74 0.97 rg 0 702 595 4 re f

% Header title & subtitle
BT /F2 26 Tf 1 1 1 rg 52 778 Td (MYL AI DESK) Tj ET
BT /F1 11 Tf 0.58 0.77 0.98 rg 52 752 Td (FORMAT RECOVERY CERTIFICATE  /  KURTARMA SERTIFIKASI) Tj ET
BT /F3 9 Tf 0.45 0.56 0.70 rg 52 728 Td (E2EE TLS 1.3  |  Argon2id Hashed  |  Zero-Plaintext Storage) Tj ET

% Identity card
1 1 1 rg 48 564 499 102 re f
0.83 0.87 0.92 RG 1 w 48 564 499 102 re S
BT /F2 10 Tf 0.35 0.43 0.55 rg 68 638 Td (CIHAZ KIMLIK BILGILERI) Tj ET
0.88 0.91 0.95 RG 0.7 w 68 628 m 527 628 l S

BT /F1 10 Tf 0.40 0.46 0.56 rg 68 604 Td (Takma Ad (@myldesk):) Tj ET
BT /F4 13 Tf 0.02 0.44 0.75 rg 225 604 Td ({esc_alias}) Tj ET

BT /F1 10 Tf 0.40 0.46 0.56 rg 68 579 Td (16 Haneli Baglanti ID:) Tj ET
BT /F4 13 Tf 0.06 0.10 0.18 rg 225 579 Td ({esc_id}) Tj ET

% 64-Character Recovery Key dark card
0.05 0.08 0.14 rg 48 334 499 198 re f
0.22 0.74 0.97 RG 1.2 w 48 334 499 198 re S

BT /F2 10 Tf 0.48 0.79 0.98 rg 68 502 Td (64 HANELI KURTARMA ANAHTARI  /  RECOVERY KEY) Tj ET
0.15 0.25 0.38 RG 0.7 w 68 492 m 527 492 l S

% 4 key chunk boxes (2x2 grid)
0.09 0.13 0.22 rg 68 430 220 44 re f
0.09 0.13 0.22 rg 307 430 220 44 re f
0.09 0.13 0.22 rg 68 378 220 44 re f
0.09 0.13 0.22 rg 307 378 220 44 re f
0.20 0.32 0.46 RG 0.8 w 68 430 220 44 re S
0.20 0.32 0.46 RG 0.8 w 307 430 220 44 re S
0.20 0.32 0.46 RG 0.8 w 68 378 220 44 re S
0.20 0.32 0.46 RG 0.8 w 307 378 220 44 re S

BT /F4 15 Tf 0.45 0.92 0.75 rg 94 447 Td ({p0}) Tj ET
BT /F4 15 Tf 0.45 0.92 0.75 rg 333 447 Td ({p1}) Tj ET
BT /F4 15 Tf 0.45 0.92 0.75 rg 94 395 Td ({p2}) Tj ET
BT /F4 15 Tf 0.45 0.92 0.75 rg 333 395 Td ({p3}) Tj ET

% Single-line copyable string
BT /F3 8.2 Tf 0.76 0.84 0.93 rg 68 352 Td (Tek satir: {esc_grouped}) Tj ET

% Amber security warning box
1.00 0.96 0.88 rg 48 190 499 112 re f
0.86 0.56 0.14 RG 1 w 48 190 499 112 re S
0.86 0.56 0.14 rg 48 190 6 112 re f

BT /F2 11 Tf 0.62 0.34 0.03 rg 70 274 Td (ONEMLI GUVENLIK BILGISI) Tj ET
BT /F1 9.8 Tf 0.35 0.22 0.06 rg 70 250 Td (1. Bu anahtar guvenlik nedeniyle sunucuda duz metin olarak saklanmaz ve yalnizca bir kez gosterilir.) Tj ET
BT /F1 9.8 Tf 0.35 0.22 0.06 rg 70 232 Td (2. Bilgisayariniza format attiginizda veya yeni bir cihaza gectiginizde uygulamayi acin:) Tj ET
BT /F2 9.8 Tf 0.35 0.22 0.06 rg 70 214 Td (   Takma Ad Yonetimi  ->  Format Sonrasi Kurtar  bolumune bu 64 karakteri girin.) Tj ET
BT /F1 9.8 Tf 0.35 0.22 0.06 rg 70 198 Td (3. Bu PDF dosyasini cevrimdisi, guvenli bir yerde saklayin ve kimseyle paylasmayin.) Tj ET

% Footer rule & metadata
0.82 0.86 0.91 RG 0.7 w 48 68 m 547 68 l S
BT /F1 8.5 Tf 0.45 0.52 0.62 rg 48 48 Td (MYL AI DESK  |  mylaidesk.muratyalcin.com.tr  |  Bu belge yerel olarak uretilmistir.) Tj ET
Q
"
    );

    let stream_bytes = stream.as_bytes();
    let objects: Vec<String> = vec![
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R /F2 5 0 R /F3 6 0 R /F4 7 0 R >> >> /Contents 8 0 R >>\nendobj\n".to_string(),
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_string(),
        "5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>\nendobj\n".to_string(),
        "6 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>\nendobj\n".to_string(),
        "7 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Courier-Bold >>\nendobj\n".to_string(),
        format!(
            "8 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
            stream_bytes.len(),
            stream
        ),
    ];

    let mut pdf = Vec::with_capacity(4096);
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let mut offsets = Vec::with_capacity(objects.len());
    for obj in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );

    pdf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_pdf_14_with_recovery_key() {
        let key = "kQxG2cBE5s3yJqLoTPNpebMUHspqQT4cLonUKeWvfhkdsnwVaQkKqNBwGQxUWjo4";
        let bytes = build_recovery_pdf("murat@myldesk", "9509 9914 3704 0502", key);
        assert!(bytes.starts_with(b"%PDF-1.4\n"));
        assert!(bytes.ends_with(b"%%EOF\n"));
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("murat@myldesk"));
        assert!(text.contains("9509 9914 3704 0502"));
        assert!(text.contains("kQxG2cBE5s3yJqLo"));
        assert!(text.contains("aQkKqNBwGQxUWjo4"));
        assert!(text.contains("xref\n0 9\n"));

        // Verify exact byte offset of object 1.
        let xref_pos = text.find("xref\n0 9\n").unwrap();
        let entry1 = &text[xref_pos + 29..xref_pos + 39];
        let off1: usize = entry1.parse().unwrap();
        assert_eq!(&bytes[off1..off1 + 7], b"1 0 obj");
    }
}
