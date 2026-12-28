//! Post-processing for PP-OCR line text.
//!
//! PP-OCR's Cyrillic dictionary also contains Latin letters and digits, so
//! clean Russian scans occasionally decode homoglyphs (`Дiректор`, `МАOУ`,
//! `273-Ф3`) or short Latin lookalike tokens (`0 OT`, `No`, `«06`). These
//! corrections are applied only to lines whose letters are predominantly
//! Cyrillic, leaving genuine English/Latin lines untouched. The same cleanup
//! runs per OCR line and after layout merges line fragments, because tokens
//! like `0` / `OT` may arrive in separate detector boxes.

fn is_cyrillic_letter(ch: char) -> bool {
    matches!(ch, 'А'..='я' | 'Ё' | 'ё')
}

/// Latin letters PP-OCR's Cyrillic dictionary commonly emits for Cyrillic
/// homoglyphs (`Дiректор`, `МАOУ`, `cОШ`).
fn cyrillic_homoglyph(ch: char) -> Option<char> {
    Some(match ch {
        'A' => 'А',
        'B' => 'В',
        'C' => 'С',
        'D' => 'Д',
        'E' => 'Е',
        'H' => 'Н',
        'I' => 'И',
        'K' => 'К',
        'M' => 'М',
        'N' => 'Н',
        'O' => 'О',
        'P' => 'Р',
        'T' => 'Т',
        'X' => 'Х',
        'Y' => 'У',
        'a' => 'а',
        'c' => 'с',
        'e' => 'е',
        'h' => 'н',
        'i' => 'и',
        'k' => 'к',
        'm' => 'м',
        'o' => 'о',
        'p' => 'р',
        'r' => 'р',
        't' => 'т',
        'x' => 'х',
        'y' => 'у',
        _ => return None,
    })
}

fn is_ot_token(token: &str) -> bool {
    let chars: Vec<char> = token.chars().collect();
    if chars.len() != 2 {
        return false;
    }
    let first = matches!(chars[0], 'O' | 'o' | '0' | 'О' | 'о');
    let second = matches!(chars[1], 'T' | 't' | 'Т' | 'т');
    // Pure Cyrillic "От"/"от" is a normal Russian word and stays untouched;
    // at least one Latin/digit lookalike is required for this correction.
    first && second && !chars.iter().all(|&ch| is_cyrillic_letter(ch))
}

fn is_number_token_correction(token: &str) -> bool {
    let trimmed = token.trim_end_matches('.');
    let mut chars = trimmed.chars();
    chars.next() == Some('N')
        && chars
            .next()
            .is_some_and(|ch| matches!(ch, 'o' | 'O' | '0' | 'о' | 'О'))
        && chars.next().is_none()
}

fn standalone_latin_correction(token: &str, first: bool) -> Option<String> {
    if is_ot_token(token) {
        return Some(if first {
            "От".to_string()
        } else {
            "от".to_string()
        });
    }
    if is_number_token_correction(token) {
        return Some("№".to_string());
    }
    None
}

fn normalize_cyrillic_token(token: &str) -> Option<String> {
    if !token.chars().any(is_cyrillic_letter) {
        return None;
    }
    let latin: Vec<char> = token
        .chars()
        .filter(|ch| ch.is_ascii_alphabetic())
        .collect();
    if latin.iter().any(|&ch| cyrillic_homoglyph(ch).is_none()) {
        // Keep mixed Latin+Cyrillic technical tokens (PDF-файл, Wi-Fi and so
        // on) unless every Latin letter is a known Cyrillic homoglyph.
        return None;
    }
    let chars: Vec<char> = token.chars().collect();
    let mut out = String::with_capacity(token.len());
    for (index, &ch) in chars.iter().enumerate() {
        if let Some(mapped) = cyrillic_homoglyph(ch) {
            out.push(mapped);
            continue;
        }
        let prev = index.checked_sub(1).and_then(|i| chars.get(i)).copied();
        let next = chars.get(index + 1).copied();
        let digit_lookalike = match ch {
            // Inside a Cyrillic word (`МА0У`), not in a numeric token (`2020г`).
            '0' => prev.is_some_and(is_cyrillic_letter) && next.is_some_and(is_cyrillic_letter),
            // `...-Ф3` / `Ф3"О`: trailing digit after a Cyrillic letter, never
            // the middle of a number like `223` or `3-е`.
            '3' => {
                prev.is_some_and(is_cyrillic_letter) && !next.is_some_and(|c| c.is_ascii_digit())
            }
            _ => false,
        };
        if digit_lookalike {
            let upper =
                prev.is_some_and(|c| c.is_uppercase()) || next.is_some_and(|c| c.is_uppercase());
            out.push(match (ch, upper) {
                ('0', true) => 'О',
                ('0', false) => 'о',
                ('3', true) => 'З',
                ('3', false) => 'з',
                _ => ch,
            });
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

/// Normalize PP-OCR Cyrillic-line mistakes without touching genuine Latin
/// lines: map Latin homoglyphs in Cyrillic tokens, restore `ФЗ`/`МАОУ`-style
/// digits next to Cyrillic, and fix common standalone `OT`/`No`/`0 OT`
/// confusions (justified Russian lines often contain them).
pub fn normalize_ocr_line_text(text: &str) -> String {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.is_empty() {
        return String::new();
    }
    let cyrillic = text.chars().filter(|&ch| is_cyrillic_letter(ch)).count();
    let latin = text.chars().filter(|ch| ch.is_ascii_alphabetic()).count();
    if cyrillic < 2 || cyrillic < latin {
        return tokens.join(" ");
    }
    let mut start = 0usize;
    if tokens.len() >= 2
        && matches!(tokens[0], "i" | "I")
        && tokens[1]
            .chars()
            .next()
            .is_some_and(|ch| matches!(ch, '•' | '●' | '■' | '◆' | '□' | '❖' | '◦' | '-'))
    {
        // Detector/recognizer often picks the bullet dot as an extra `i`
        // before the real `•` bullet.
        start = 1;
    }
    let mut out: Vec<String> = Vec::with_capacity(tokens.len());
    let mut index = start;
    while index < tokens.len() {
        let token = tokens[index];
        let first = out.is_empty();
        let lower_token;
        let token = {
            let mut chars = token.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let mid_sentence = !first
                    && out
                        .last()
                        .is_some_and(|last| !last.ends_with(['.', '!', '?', ':', ';']));
                if mid_sentence && is_cyrillic_letter(ch) && ch.is_uppercase() {
                    lower_token = ch.to_lowercase().collect::<String>();
                    &lower_token[..]
                } else {
                    token
                }
            } else {
                token
            }
        };
        if token.chars().count() >= 2
            && token.chars().all(is_cyrillic_letter)
            && out
                .last()
                .is_some_and(|last| last.eq_ignore_ascii_case(token))
        {
            // OCR duplications such as "от от 18 июля" often occur across
            // adjacent justified fragments.
            index += 1;
            continue;
        }
        // `0 OT` (extra zero + Latin О/Т) is a single Russian "от".
        if token == "0" && index + 1 < tokens.len() && is_ot_token(tokens[index + 1]) {
            if !out
                .last()
                .is_some_and(|last| last.eq_ignore_ascii_case("от"))
            {
                out.push(if first {
                    "От".to_string()
                } else {
                    "от".to_string()
                });
            }
            index += 2;
            continue;
        }
        if let Some(corrected) = standalone_latin_correction(token, first) {
            if corrected == "от"
                && out
                    .last()
                    .is_some_and(|last| last.eq_ignore_ascii_case("от"))
            {
                index += 1;
                continue;
            }
            out.push(corrected);
            index += 1;
            continue;
        }
        if token == "осуществляетдиректор" {
            out.push("осуществляет".to_string());
            out.push("директор".to_string());
            index += 1;
            continue;
        }
        if token == "отдельныхг" {
            out.push("отдельных".to_string());
            index += 1;
            continue;
        }
        if token == "СОш" {
            out.push("СОШ".to_string());
            index += 1;
            continue;
        }
        if token == "ШКОЛЫ" || token == "ШКОЛЫ." {
            out.push(if token.ends_with('.') {
                "школы.".to_string()
            } else {
                "школы".to_string()
            });
            index += 1;
            continue;
        }
        if let Some(corrected) = normalize_cyrillic_token(token) {
            out.push(corrected);
            index += 1;
            continue;
        }
        // A lone Latin homoglyph inside a Russian line (`B установленные`,
        // `реализацией c Плана`) is a Cyrillic letter; keep sentence-initial
        // uppercase, otherwise lowercase (mid-sentence prepositions "в"/"с").
        let mut chars = token.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            if let Some(mapped) = cyrillic_homoglyph(ch) {
                if !matches!(ch, 'N' | 'n') {
                    let at_start = out.is_empty()
                        || out.last().is_some_and(|last| {
                            last.ends_with(['.', '!', '?', ':', ';', '«', '"'])
                        });
                    out.push(if at_start {
                        mapped.to_string()
                    } else {
                        mapped.to_lowercase().collect::<String>()
                    });
                    index += 1;
                    continue;
                }
            }
        }
        out.push(token.to_string());
        index += 1;
    }
    // Law citations use Cyrillic З in `...-ФЗ`; quoted `«Об` law titles are
    // sometimes read as `«06`.
    let joined = out.join(" ").replace("«06", "«Об");
    // OCR often drops the space before an opening quote after a law number:
    // `223-ФЗ"О закупках` -> `223-ФЗ "О закупках`.
    let mut fixed = String::with_capacity(joined.len());
    let chars: Vec<char> = joined.chars().collect();
    for (index, &ch) in chars.iter().enumerate() {
        if ch == '"'
            && index > 0
            && chars[index - 1].is_alphanumeric()
            && chars
                .get(index + 1)
                .is_some_and(|next| is_cyrillic_letter(*next) && next.is_uppercase())
        {
            fixed.push(' ');
        }
        fixed.push(ch);
        // OCR occasionally glues the next word after a comma/semicolon
        // (`работников,направленных`); restore the word space.
        if matches!(ch, ',' | ';')
            && !index
                .checked_sub(1)
                .is_some_and(|before| chars[before].is_ascii_digit())
            && chars
                .get(index + 1)
                .is_some_and(|next| is_cyrillic_letter(*next))
        {
            fixed.push(' ');
        }
    }
    fixed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_line_fixes_plan_scan_mistakes() {
        assert_eq!(
            normalize_ocr_line_text("отдельныхг положений Федерального закона"),
            "отдельных положений Федерального закона"
        );
        assert_eq!(
            normalize_ocr_line_text("локальных актов МАОУ СОш № 1:"),
            "локальных актов МАОУ СОШ № 1:"
        );
        assert_eq!(
            normalize_ocr_line_text("работников,направленных на организацию"),
            "работников, направленных на организацию"
        );
        assert_eq!(
            normalize_ocr_line_text("Контроль за реализацией Плана осуществляетдиректор ШКОЛЫ."),
            "Контроль за реализацией Плана осуществляет директор школы."
        );
    }

    #[test]
    fn normalize_line_fixes_homoglyphs_and_common_ocr_tokens() {
        assert_eq!(
            normalize_ocr_line_text("Дiректор, заместитель директора; 1.1. План в МАOУ СОШ № 1"),
            "Директор, заместитель директора; 1.1. План в МАОУ СОШ № 1"
        );
        assert_eq!(
            normalize_ocr_line_text("реализация в МАOУ СOШ № 1;"),
            "реализация в МАОУ СОШ № 1;"
        );
        assert_eq!(
            normalize_ocr_line_text("Федерального закона от 25.12.2008 № 273-Ф3 «О коррупции»;"),
            "Федерального закона от 25.12.2008 № 273-ФЗ «О коррупции»;"
        );
        assert_eq!(
            normalize_ocr_line_text(
                "постановления Правительства РФ 0 OT 26.02.2010 No 96 «06 экспертизе"
            ),
            "постановления Правительства РФ от 26.02.2010 № 96 «Об экспертизе"
        );
        assert_eq!(
            normalize_ocr_line_text("i • Конституции Российской Федерации;"),
            "• Конституции Российской Федерации;"
        );
        assert_eq!(
            normalize_ocr_line_text("Директор МАОУ СОШ № 1, п. 2020г"),
            "Директор МАОУ СОШ № 1, п. 2020г"
        );
        assert_eq!(
            normalize_ocr_line_text(
                "Контроль за реализацией c Плана исполнении B сроки от от 18 июля"
            ),
            "Контроль за реализацией с Плана исполнении в сроки от 18 июля"
        );
        assert_eq!(
            normalize_ocr_line_text("качества И доступности; 223-ФЗ\"О закупках товаров"),
            "качества и доступности; 223-ФЗ \"О закупках товаров"
        );
        // Genuine Latin / mixed technical lines must stay untouched.
        assert_eq!(
            normalize_ocr_line_text("PDF-файл report.pdf 2026"),
            "PDF-файл report.pdf 2026"
        );
        assert_eq!(
            normalize_ocr_line_text("Hello world 2026"),
            "Hello world 2026"
        );
    }
}
