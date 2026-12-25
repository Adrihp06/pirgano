//! Query/content language detection: script first, then lexical cues, then `whatlang`.
//!
//! `"en"` doubles as the "unsure" answer, so callers can let geography override it.

/// Alphabetic non-Latin scripts: (language, first code point, last code point).
const SCRIPTS: &[(&str, char, char)] = &[
    ("ru", '\u{0400}', '\u{04FF}'),
    ("el", '\u{0370}', '\u{03FF}'),
    ("el", '\u{1F00}', '\u{1FFF}'),
    ("hy", '\u{0530}', '\u{058F}'),
    ("he", '\u{0590}', '\u{05FF}'),
    ("ar", '\u{0600}', '\u{06FF}'),
    ("hi", '\u{0900}', '\u{097F}'),
    ("bn", '\u{0980}', '\u{09FF}'),
    ("pa", '\u{0A00}', '\u{0A7F}'),
    ("gu", '\u{0A80}', '\u{0AFF}'),
    ("ta", '\u{0B80}', '\u{0BFF}'),
    ("te", '\u{0C00}', '\u{0C7F}'),
    ("kn", '\u{0C80}', '\u{0CFF}'),
    ("ml", '\u{0D00}', '\u{0D7F}'),
    ("si", '\u{0D80}', '\u{0DFF}'),
    ("th", '\u{0E00}', '\u{0E7F}'),
    ("my", '\u{1000}', '\u{109F}'),
    ("ka", '\u{10A0}', '\u{10FF}'),
    ("am", '\u{1200}', '\u{137F}'),
    ("km", '\u{1780}', '\u{17FF}'),
];

/// Characters found in Chinese (simplified or traditional) but not in everyday Japanese.
const CHINESE_ONLY: &str =
    "们这么吗什怎哪个为时门车书东发实现设据优价钱买卖贵鱼馆园饭厅网页软应问题广麼嗎們這臺灣";

const JAPANESE_CUES: &[&str] = &[
    "日本",
    "市",
    "区",
    "県",
    "都",
    "府",
    "寺",
    "神社",
    "神苑",
    "古墳",
    "亭",
    "山",
    "城",
    "富士",
    "資料館",
    "公園",
];

/// Latin-script cues: (language, strong words worth 2, weak words worth 1).
/// Words shared between languages are listed in each, so they cancel out.
const WORDS: &[(&str, &str, &str)] = &[
    (
        "en",
        "the what how where when why which with best near things to is are does church chapel abbey \
         scotland england wales edinburgh london cheap open hours weather current newest latest \
         above below between within during before after without should would could using \
         from into through days weeks years time size length distance launch default",
        "of and for in on old town by at use first new find get run code flow",
    ),
    (
        "es",
        "dónde donde cómo cuál cuáles qué cuándo mejor mejores cerca hoy también quien cuando \
         porque desde hasta entre sin más hay hacer buscar descargar instalar precio noticias \
         últimas horario españa calle playa iglesia barato baratos comer tiempo quiero última \
         último ultimas últimos ultima ultimo quienes antes despues después mientras según segun aún \
         tambien insertar guardar activar máximo mínimo maximo minimo fecha flujo artículo \
         articulo datos ejemplo ancho largo estable funciona explica necesito cuales cual \
         configurar obtener aprender mediante acerca español guia guía cargar cabeceras \
         predeterminado predeterminada defecto",
        "de la el los las del en y es un una para con por como que ver al si se su sus este esta \
         pero tiene mas son unir usar resultado frente agua puede actual publicado \
         publicada cada durante vida",
    ),
    (
        "it",
        "dove cosa quando perché qual quale migliore migliori vicino oggi italia chiesa parrocchia \
         piazza spiaggia mangiare vedere gli della delle dello nella sono è configurare economico \
         voglio fare domani quante quanti quanto posso trovare orari prezzo ricerca notizie ultime \
         ultimo ultima predefinito predefinita",
        "di il la le un una per con che come da del nel a e",
    ),
    (
        "fr",
        "où comment pourquoi quand quel quelle quels meilleur meilleurs près aujourd église avec \
         plage manger voir est une pas cher combien dans par trouver installer télécharger prix horaires actualités \
         résultats récupérer défaut",
        "de la le les un en et du au aux pour sur que à des",
    ),
    (
        "de",
        "wie wo warum wann welche welcher beste besten nähe heute und der das ist nicht mit für \
         kirche straße strand günstig deutschland essen gehen ich finden preise öffnungszeiten nachrichten kann man",
        "die in ein eine zu von im am bei den auf zum zur aus",
    ),
    (
        "pt",
        "onde quando porque melhor melhores perto hoje portugal igreja praia não uma você comer \
         fazer barato rua é foi são tem quais preços horários notícias encontrar instalar configurar padrão padrao",
        "de da do das dos o os a em um para com por como que ver",
    ),
    (
        "ca",
        "església catalunya platja amb què millor millors avui menjar carrer",
        "de la el els les un una per com on a i",
    ),
    (
        "nl",
        "hoe waar waarom wanneer welke beste vandaag het een niet voor met kerk strand goedkoop",
        "de van in op en is",
    ),
    (
        "pl",
        "gdzie jak dlaczego kiedy najlepsze najlepszy jest się nie",
        "w na z do",
    ),
    (
        "sv",
        "hur var varför när bästa och inte är jag",
        "på att för med",
    ),
    ("tr", "nasıl nerede neden için değil yakın bir", "ve"),
    ("ro", "unde cum când pentru este sunt și", "de la în"),
    (
        "id",
        "bagaimana dimana mengapa yang dengan untuk tidak",
        "di dan",
    ),
];

fn is_vietnamese(c: char) -> bool {
    matches!(c, 'ơ' | 'ư' | '\u{1EA0}'..='\u{1EF9}')
}

/// Spelling clues: (language, weight).
fn letter_cues(c: char) -> &'static [(&'static str, u32)] {
    match c {
        'ñ' | '¿' | '¡' => &[("es", 2)],
        'ã' | 'õ' => &[("pt", 2)],
        'ß' => &[("de", 2)],
        'ä' | 'ö' => &[("de", 1), ("sv", 1)],
        'ü' => &[("de", 1), ("tr", 1)],
        'œ' | 'ê' | 'û' => &[("fr", 1)],
        'ç' => &[("fr", 1), ("pt", 1), ("ca", 1)],
        'ì' | 'ò' => &[("it", 1)],
        'ł' | 'ą' | 'ę' | 'ż' | 'ź' => &[("pl", 2)],
        'ğ' | 'ı' => &[("tr", 2)],
        'ț' | 'ș' | 'ă' => &[("ro", 2)],
        'ř' | 'ů' => &[("cs", 2)],
        'ő' | 'ű' => &[("hu", 2)],
        _ => &[],
    }
}

fn detect_script(text: &str, lower: &str) -> Option<&'static str> {
    // CJK and Hangul win on presence: one ideograph in a Latin query is meaningful.
    let any = |f: fn(char) -> bool| text.chars().any(f);
    if any(
        |c| matches!(c, '\u{3041}'..='\u{30FA}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}'),
    ) {
        return Some("ja");
    }
    if any(
        |c| matches!(c, '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}'),
    ) {
        return Some("ko");
    }
    if any(|c| matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}')) {
        let chinese = text.chars().any(|c| CHINESE_ONLY.contains(c));
        let japanese = text.contains("Japan") || JAPANESE_CUES.iter().any(|cue| text.contains(cue));
        return Some(if !chinese && japanese { "ja" } else { "zh" });
    }

    // Other scripts need a word of 2+ letters, so a lone "λ" or "Δ" does not decide.
    let lang = SCRIPTS.iter().find_map(|&(lang, from, to)| {
        lower
            .split_whitespace()
            .any(|w| w.chars().filter(|c| (from..=to).contains(c)).count() >= 2)
            .then_some(lang)
    })?;

    let has = |set: &str| lower.chars().any(|c| set.contains(c));
    let has_word = |set: &[&str]| {
        lower
            .split(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
            .any(|w| set.contains(&w))
    };
    Some(match lang {
        "ru" if has("ђћ") => "sr",
        "ru" if has("ѓќѕ") => "mk",
        "ru" if has("јљњџ") => "sr",
        "ru" if has("ў") => "be",
        "ru" if has("їєґі") || has_word(&["як", "що", "чи"]) => "uk",
        "ru" if has_word(&["къде", "какво", "най", "добър"]) => "bg",
        "ar" if has("ٹڈڑںہے") => "ur",
        "ar" if has("پچژگیک") => "fa",
        "hi" if has("ळ") || has_word(&["आहे"]) => "mr",
        other => other,
    })
}

// A work or organization can have an English name even in a question
// written in another language. Give the grammatical opening of a short
// question priority over the words in its title. Avoid names, metric
// acronyms and initialisms such as CHI, WER and WHO.
fn question_language(text: &str) -> Option<&'static str> {
    let text = text.trim();
    if text.len() > 320 || text.contains(['\n', '\r']) {
        return None;
    }
    let mut words = text.trim_start_matches('¿').split_whitespace();
    let first = words.next()?;
    let second = words.next()?;
    if words.next().is_none()
        || !second.starts_with(char::is_lowercase)
        || first.chars().all(char::is_uppercase)
    {
        return None;
    }
    match first.to_lowercase().as_str() {
        "quién" | "quien" | "quiénes" | "quienes" => Some("es"),
        "wer" | "wem" | "wen" | "wessen" | "woher" | "wohin" => Some("de"),
        "quem" => Some("pt"),
        "qui" if !matches!(second, "si" | "è" | "non" | "sono" | "ci") => Some("fr"),
        "chi"
            if !matches!(
                second,
                "square" | "squared" | "distribution" | "test" | "symbol"
            ) =>
        {
            Some("it")
        }
        "who" | "whom" | "whose" | "who's" | "who’s" => Some("en"),
        _ => None,
    }
}

fn detect_latin_cues(lower: &str) -> Option<&'static str> {
    let mut scores: Vec<(&'static str, u32)> = Vec::new();
    let mut add = |lang: &'static str, points: u32| match scores.iter_mut().find(|s| s.0 == lang) {
        Some(s) => s.1 += points,
        None => scores.push((lang, points)),
    };

    // The opening words are enough, and keep the cost flat on long pages.
    let words = lower
        .split(|c: char| !(c.is_alphabetic() || c == '¿' || c == '¡'))
        .filter(|w| !w.is_empty())
        .take(500);
    let mut standard_compound = false;
    let mut german_preposition = false;
    for word in words {
        let word_trimmed = word.trim_matches(['¿', '¡']);
        german_preposition |= matches!(word_trimmed, "von" | "für" | "bei");
        let mut listed = false;
        for &(lang, strong, weak) in WORDS {
            if strong.split_whitespace().any(|w| w == word_trimmed) {
                add(lang, 2);
                listed = true;
            } else if weak.split_whitespace().any(|w| w == word_trimmed) {
                add(lang, 1);
                listed = true;
            }
        }
        // A listed word already counts; its accents must not count twice.
        if !listed {
            // German compounds only count as a weak hint alongside a
            // second signal, e.g. "Standardverzeichnis von ...".
            standard_compound |= word_trimmed
                .strip_prefix("standard")
                .is_some_and(|tail| tail.chars().count() >= 3);
            // Written searches frequently omit accents. Do not rely on an
            // n-gram guess from the neighbouring product or proper name.
            if word_trimmed.chars().count() > 5
                && ["ción", "ciones", "cion", "amiento", "amientos", "idad"]
                    .iter()
                    .any(|suffix| word_trimmed.ends_with(suffix))
            {
                add("es", 2);
            }
            for c in word.chars() {
                for &(lang, points) in letter_cues(c) {
                    add(lang, points);
                }
            }
        } else if word.starts_with(['¿', '¡']) {
            add("es", 2);
        }
    }

    if standard_compound && german_preposition {
        add("de", 1);
    }
    scores.sort_by_key(|s| std::cmp::Reverse(s.1));
    let &(lang, best) = scores.first()?;
    let runner_up = scores.get(1).map_or(0, |s| s.1);
    (best >= 2 && best > runner_up).then_some(lang)
}

/// Detect an ISO 639-1 two-letter language code, returning `"en"` when unsure.
pub fn detect_language(text: &str) -> String {
    let lower = text.to_lowercase();
    if let Some(lang) = detect_script(text, &lower) {
        return lang.to_string();
    }
    // One Vietnamese name in an English sentence or page must not decide.
    let words = lower.split_whitespace().count();
    let vietnamese = lower
        .split_whitespace()
        .filter(|w| w.chars().any(is_vietnamese))
        .count();
    if vietnamese >= 2 && vietnamese * 5 >= words {
        return "vi".to_string();
    }
    // Catalan place names that share most of their words with Spanish.
    if ["l'alguer", "benicàssim", "cadaqués", "l·l"]
        .iter()
        .any(|cue| lower.contains(cue))
    {
        return "ca".to_string();
    }
    if let Some(lang) = question_language(text).or_else(|| detect_latin_cues(&lower)) {
        return lang.to_string();
    }

    // On short queries whatlang often reports low confidence, even for obvious
    // phrases. Use a compact n-gram classifier as a second opinion in that case.
    let words = text.split_whitespace().count();
    if words < 3 {
        return "en".into();
    }
    let Some(info) = whatlang::detect(text).filter(|info| info.is_reliable() && words >= 4) else {
        use whichlang::Lang;
        return match whichlang::detect_language(text) {
            Lang::Spa => "es",
            Lang::Por => "pt",
            Lang::Fra => "fr",
            Lang::Deu => "de",
            Lang::Ita => "it",
            Lang::Nld => "nl",
            Lang::Swe => "sv",
            Lang::Tur => "tr",
            Lang::Vie => "vi",
            _ => "en",
        }
        .into();
    };
    match info.lang() {
        whatlang::Lang::Spa => "es",
        whatlang::Lang::Fra => "fr",
        whatlang::Lang::Deu => "de",
        whatlang::Lang::Por => "pt",
        whatlang::Lang::Ita => "it",
        whatlang::Lang::Nld => "nl",
        whatlang::Lang::Pol => "pl",
        whatlang::Lang::Cat => "ca",
        whatlang::Lang::Swe => "sv",
        whatlang::Lang::Dan => "da",
        whatlang::Lang::Nob => "nb",
        whatlang::Lang::Fin => "fi",
        whatlang::Lang::Tur => "tr",
        whatlang::Lang::Ron => "ro",
        whatlang::Lang::Ces => "cs",
        whatlang::Lang::Hun => "hu",
        whatlang::Lang::Ind => "id",
        _ => "en",
    }
    .to_string()
}

/// The language of a page, by what it declares and what its text looks like. Nothing when neither
/// tells: unlike [`detect_language`], it never answers `"en"` for want of a better one.
pub fn page_language(declared: Option<&str>, text: &str) -> Option<String> {
    // Close enough for the statistics to take one for another.
    const ALIKE: [&[&str]; 3] = [
        &["no", "nb", "nn", "da"],
        &["hr", "sr", "bs", "sh"],
        &["id", "ms"],
    ];
    const OTHER_SCRIPTS: &str = "ja zh ko el ru uk bg sr mk be ar he fa hi th ka hy";
    let declared = declared.and_then(|code| code.split(['-', '_']).next());
    let declared = declared.map(|code| code.trim().to_lowercase());
    let declared = declared.filter(|code| (2..=3).contains(&code.len()));
    let words = text
        .split_whitespace()
        .filter(|w| !w.contains("](") && !w.contains("://"));
    let words: Vec<&str> = words.take(2_000).collect();
    let seen = whatlang::detect(&words.join(" "))
        .filter(|info| words.len() >= 20 && info.is_reliable())
        .and_then(|info| two_letters(info.lang()));
    match (declared, seen) {
        (Some(declared), Some(seen)) => {
            // It cannot see Galician or Basque, and takes them for a language it knows.
            let visible = whatlang::Lang::all()
                .iter()
                .any(|l| two_letters(*l) == Some(&declared));
            let alike =
                |group: &&[&str]| group.contains(&declared.as_str()) && group.contains(&seen);
            // A page in Japanese and English is a Japanese page, and has more spaces in English.
            let letters = text.chars().filter(|c| c.is_alphabetic());
            let (mut all, mut other) = (0, 0);
            for c in letters {
                all += 1;
                other += usize::from(!matches!(c as u32, 0..=0x24F | 0x1E00..=0x1EFF));
            }
            let both = OTHER_SCRIPTS.split(' ').any(|l| l == declared) && other * 10 >= all;
            let trusted = !visible || both || ALIKE.iter().any(alike);
            Some(if trusted { declared } else { seen.to_owned() })
        }
        (None, seen) => {
            // A link to the version in Korean does not make a page Korean, and Japanese has no
            // spaces to count words by: what most of the text is written in decides.
            let own = words.join(" ");
            let count = |of: fn(char) -> bool| own.chars().filter(|c| of(*c)).count();
            let hangul = count(|c| matches!(c, '\u{AC00}'..='\u{D7AF}'));
            let kana = count(|c| matches!(c, '\u{3041}'..='\u{30FA}'));
            let han = count(|c| matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'));
            let asian = hangul + kana + han;
            if asian >= 10 && asian * 3 >= count(char::is_alphabetic) {
                let language = if hangul * 2 > asian {
                    "ko"
                } else if kana * 10 >= asian {
                    "ja"
                } else {
                    "zh"
                };
                return Some(language.to_owned());
            }
            let plain: String = own.chars().filter(|c| (*c as u32) < 0x2E80).collect();
            let guess = || Some(detect_language(&plain)).filter(|code| code != "en");
            seen.map(str::to_owned).or_else(guess)
        }
        (declared, seen) => declared.or(seen.map(str::to_owned)),
    }
}

fn two_letters(lang: whatlang::Lang) -> Option<&'static str> {
    const CODES: &str = "afr:af aka:ak amh:am ara:ar aze:az bel:be ben:bn bul:bg cat:ca ces:cs \
         cmn:zh cym:cy dan:da deu:de ell:el eng:en epo:eo est:et fin:fi fra:fr guj:gu heb:he hin:hi \
         hrv:hr hun:hu hye:hy ind:id ita:it jav:jv jpn:ja kan:kn kat:ka khm:km kor:ko lat:la lav:lv \
         lit:lt mal:ml mar:mr mkd:mk mya:my nep:ne nld:nl nob:nb ori:or pan:pa pes:fa pol:pl por:pt \
         ron:ro rus:ru sin:si slk:sk slv:sl sna:sn spa:es srp:sr swe:sv tam:ta tel:te tgl:tl tha:th \
         tuk:tk tur:tr ukr:uk urd:ur uzb:uz vie:vi yid:yi zul:zu";
    let code = lang.code();
    let mut pairs = CODES
        .split_whitespace()
        .filter_map(|pair| pair.split_once(':'));
    pairs.find(|(three, _)| *three == code).map(|(_, two)| two)
}

#[cfg(test)]
mod tests {
    use super::{detect_language, page_language};

    #[test]
    fn a_page_is_in_the_language_of_its_text_or_in_the_declared_one() {
        let german = "Das Museum liegt am See und ist im Sommer jeden Tag geöffnet. Die Führungen \
                      beginnen am Tor, und Kinder zahlen keinen Eintritt, wenn sie mit den Eltern kommen.";
        let galician = "O mosteiro está na beira do río e pódese visitar todos os días do ano. As \
                        visitas comezan na porta da igrexa e os nenos non pagan entrada ningunha.";
        // Templates come with "en-US" and nobody changes it.
        assert_eq!(page_language(Some("en-US"), german).as_deref(), Some("de"));
        assert_eq!(page_language(None, german).as_deref(), Some("de"));
        assert_eq!(
            page_language(Some("gl-ES"), galician).as_deref(),
            Some("gl")
        );
        assert_eq!(
            page_language(Some("eu"), "Ordutegia").as_deref(),
            Some("eu")
        );
        assert_eq!(page_language(None, "Menu"), None);
        let japanese =
            "全国に三万社あるといわれるお社の総本宮です。毎日、朝から夕方まで参拝できます。";
        for menu in [
            "",
            " 한국어 ",
            " [한국어 안내](https://a.example/ko) English ",
        ] {
            let text = format!("{japanese}{menu}");
            assert_eq!(page_language(None, &text).as_deref(), Some("ja"));
        }
        let chinese = "清朝皇帝的宫殿位于北京城的中心，每天早上开放参观。";
        assert_eq!(page_language(None, chinese).as_deref(), Some("zh"));
        let korean = "매일 아침부터 저녁까지 궁궐을 관람할 수 있습니다. 日本語";
        assert_eq!(page_language(None, korean).as_deref(), Some("ko"));
        let menu = "The castle opens every day of the year from ten to five. 한국어 日本語";
        assert_ne!(page_language(None, menu).as_deref(), Some("ko"));
        let both = "四季折々の庭園や現代アートの展示を、限定公開期間中にご覧いただけます。Our garden offers \
                    seasonal beauty, from cherry blossoms and hydrangeas to autumn leaves and snow. \
                    Reservation is not required, and the visit takes about an hour.";
        assert_eq!(page_language(Some("ja"), both).as_deref(), Some("ja"));
        let english = both.split_once('。').unwrap().1;
        assert_eq!(page_language(Some("ja"), english).as_deref(), Some("en"));
    }

    fn check(cases: &[(&str, &str)]) {
        for (text, lang) in cases {
            assert_eq!(detect_language(text), *lang, "{text}");
        }
    }

    #[test]
    fn grammatical_opening_precedes_an_embedded_title() {
        for title in [
            "Wen Jiabao at the UN",
            "Chi Chi Rodríguez",
            "WER model evaluation",
        ] {
            assert!(super::question_language(title).is_none());
        }
        check(&[
            ("¿Quién inventó el World Wide Web?", "es"),
            ("Wer gründete die Academy of Arts and Sciences?", "de"),
            ("Chi dirige The Wall Street Journal?", "it"),
            ("Qui a réalisé The Shape of Water ?", "fr"),
            ("Quem desenhou a Sydney Opera House?", "pt"),
            ("Who directed La vita è bella?", "en"),
            ("WHO guía de alimentación", "es"),
            ("chi square test of independence", "en"),
            ("The Who tour dates", "en"),
            ("WER de la transcripción", "es"),
            ("Qui si mangia bene in Italia", "it"),
        ]);
    }

    #[test]
    fn short_latin_queries() {
        check(&[
            ("dove mangiare a Roma", "it"),
            ("dónde comer en Sevilla", "es"),
            ("where to eat in Rome", "en"),
            ("wo essen in Berlin", "de"),
            ("où manger à Lyon", "fr"),
            ("onde comer em Lisboa", "pt"),
            ("Chiesa di San Marco", "it"),
            ("Église Notre-Dame", "fr"),
            ("Igreja de São Roque", "pt"),
            ("St Giles church", "en"),
        ]);
    }

    #[test]
    fn technical_defaults_distinguish_language_from_product_names() {
        check(&[
            ("PostgreSQL default port", "en"),
            ("OpenSSL default timeout", "en"),
            ("MariaDB default port", "en"),
            ("GitLab default user", "en"),
            ("curl default protocol", "en"),
            ("Standardverzeichnis von Git", "de"),
            ("Standardport von Redis", "de"),
            ("standardized testing in schools", "en"),
            ("PostgreSQL puerto predeterminado", "es"),
            ("directorio por defecto de Git", "es"),
            ("utente predefinito di GitLab", "it"),
            ("port par défaut de nginx", "fr"),
            ("porta padrão do nginx", "pt"),
        ]);
    }

    #[test]
    fn mixed_technical_terms() {
        check(&[
            ("come configurare docker compose", "it"),
            ("cómo configurar nginx reverse proxy", "es"),
            ("wie funktioniert async in Rust", "de"),
            ("comment installer kubernetes", "fr"),
            ("rust tokio spawn_blocking", "en"),
            ("what does Δ mean", "en"),
            ("how to use λ in python", "en"),
        ]);
    }

    #[test]
    fn bilingual_short_queries_and_anchors() {
        check(&[
            ("ultima actualizacion de Fedora", "es"),
            ("guia de instalacion en macOS", "es"),
            ("¿Como se cambia el tamaño de pantalla?", "es"),
            ("última versión estable de PowerShell", "es"),
            ("distance from Mexico to Peru", "en"),
            ("newest Chrome release", "en"),
            ("how to use curl without a proxy", "en"),
            ("installazione di PostgreSQL", "it"),
            ("como instalar em casa", "pt"),
        ]);
    }

    #[test]
    fn country_names_do_not_override_the_query_language() {
        check(&[
            ("best hotels in Portugal", "en"),
            ("italian food", "en"),
            ("things to do in España", "en"),
            ("Die Hard", "en"),
        ]);
    }

    #[test]
    fn scripts() {
        check(&[
            ("城山", "ja"),
            ("一富士", "ja"),
            ("京都のラーメン", "ja"),
            ("北京有什么好吃的", "zh"),
            ("kubernetes 教程", "zh"),
            ("서울 맛집", "ko"),
            ("погода в Москве", "ru"),
            ("як приготувати борщ", "uk"),
            ("къде да ям", "bg"),
            ("بهترین رستوران تهران", "fa"),
            ("أفضل المطاعم", "ar"),
            ("מסעדות בתל אביב", "he"),
            ("दिल्ली का मौसम", "hi"),
            ("ร้านอาหารใกล้ฉัน", "th"),
            ("quán ăn ngon ở Hà Nội", "vi"),
            ("who is Nguyễn Du", "en"),
        ]);
    }
}
