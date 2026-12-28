//! Ranked, deterministic local Start search, independent of GTK and processes.
//! Only known catalog rows can be launched; search never runs arbitrary text.
pub(crate) fn normalize(value: &str) -> String {
    value.to_lowercase().chars().map(|c| match c {
        'à'|'á'|'â'|'ä'|'ã' => 'a',
        'è'|'é'|'ê'|'ë' => 'e',
        'ì'|'í'|'î'|'ï' => 'i',
        'ò'|'ó'|'ô'|'ö'|'õ' => 'o',
        'ù'|'ú'|'û'|'ü' => 'u',
        _ => c,
    }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A lower rank is better. Exact labels and title prefixes always outrank
/// descriptions or keywords. Distinct words may match in any order.
pub fn rank(query: &str, title: &str, keywords: &str) -> Option<u8> {
    let query=normalize(query);
    if query.is_empty(){return None;}
    let title=normalize(title);
    let keywords=normalize(keywords);
    rank_normalized(&query,&title,&keywords)
}

pub(crate) fn rank_normalized(query:&str,title:&str,keywords:&str)->Option<u8>{
    if query.is_empty(){return None;}
    if title==query {return Some(0);}
    if title.starts_with(query) {return Some(1);}
    if title.contains(query) {return Some(2);}
    if query.split_whitespace().all(|word|title.contains(word)) {return Some(3);}
    if query.split_whitespace().all(|word|title.contains(word)||keywords.contains(word)) {
        return Some(4);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn exact_and_partial_titles_beat_metadata() {
        assert_eq!(rank(" FIREFOX ", "Firefox", ""),Some(0));
        assert_eq!(rank("firef","Firefox Web Browser",""),Some(1));
        assert_eq!(rank("firefox","Other Browser","Firefox"),Some(4));
        assert_eq!(rank("probe zeta","Zeta Search Probe",""),Some(3));
    }
    #[test] fn descriptive_keywords_and_accents() {
        assert_eq!(rank("accessibilita","Accessibilità",""),Some(0));
        assert_eq!(rank("wifi bluetooth","Rete e Bluetooth","connessione wifi"),Some(4));
        assert_eq!(rank("risoluzione","Impostazioni · Schermo","monitor risoluzione"),Some(4));
        assert_eq!(rank("documenti","Cartella · Documenti",""),Some(2));
    }
    #[test] fn no_empty_or_partial_multiword_false_positives() {
        assert_eq!(rank("  ","Firefox","browser"),None);
        assert_eq!(rank("firefox inesistente","Firefox","browser"),None);
        assert_eq!(rank("zzzz","Firefox","browser"),None);
    }
}
