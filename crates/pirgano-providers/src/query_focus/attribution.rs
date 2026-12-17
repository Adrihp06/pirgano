//! Direct attribution questions can identify the object of the search.
//! Give label and article indexes the object, verbatim, in their first request.
//! The original question still drives ranking. Never infer the missing person.

use crate::engine::fold_basic;

fn take_word(text: &str) -> Option<(&str, &str)> {
    let (word, rest) = text.split_once(char::is_whitespace)?;
    Some((word, rest.trim_start()))
}

pub(crate) fn attribution_subject<'a>(raw: &'a str, lang: &str) -> Option<&'a str> {
    let text = raw
        .trim()
        .trim_start_matches('¿')
        .trim_end_matches('?')
        .trim();
    if text.len() > 320
        || text.contains([
            '"', '“', '”', '«', '»', ':', '/', '(', ')', '|', '*', '=', '+', '?', '\n', '\r',
        ])
    {
        return None;
    }
    let (who, rest) = take_word(text)?;
    if who.chars().all(char::is_uppercase) {
        return None;
    }
    let (mut verb, mut object) = take_word(rest)?;
    let verbs = match (lang, fold_basic(who).as_str()) {
        ("en", "who") => {
            "wrote writes composed sings sang recorded performs performed plays played directed created painted designed developed invented built founded discovered"
        }
        ("es", "quien" | "quienes") => {
            "escribio escribieron compuso canta cantan canto cantaba interpreta interpreto grabo dirigio creo pinto diseno desarrollo invento construyo fundo descubrio"
        }
        ("pt", "quem") => {
            "escreveu compos canta cantou cantava interpreta interpretou gravou dirigiu criou pintou projetou desenvolveu inventou construiu fundou descobriu"
        }
        ("fr", "qui") => {
            if matches!(verb, "a" | "avait") {
                (verb, object) = take_word(object)?;
            }
            "ecrit compose chante chantait joue jouait interprete enregistre realise cree peint concu developpe invente construit fonde decouvert"
        }
        ("it", "chi") => {
            if matches!(verb, "ha" | "aveva") {
                (verb, object) = take_word(object)?;
            }
            "scritto composto canta cantava cantato interpreta interpretava interpretato inciso diretto creato dipinto progettato sviluppato inventato costruito fondato scoperto"
        }
        ("de", "wer") => {
            if matches!(verb, "hat" | "hatte") {
                let (title, participle) = object.rsplit_once(char::is_whitespace)?;
                verb = participle;
                object = title.trim_end();
                "geschrieben komponiert gesungen gespielt gedreht geschaffen gemalt entworfen entwickelt erfunden gebaut gegrundet entdeckt"
            } else {
                "schrieb komponierte singt sang spielt spielte drehte schuf malte entwarf entwickelte erfand baute grundete entdeckte"
            }
        }
        _ => return None,
    };
    let folded = fold_basic(verb);
    if !verbs.split_whitespace().any(|v| v == folded) {
        return None;
    }
    // Preserve all names, dates, punctuation and words inside a title.
    // Leave negations, comparisons, explicit operators and incomplete
    // objects to the regular search path.
    let mut significant = false;
    let mut conjunction = false;
    for (index, word) in object.split_whitespace().enumerate() {
        if index >= 16 || word.starts_with('-') || matches!(word, "AND" | "OR" | "NOT") {
            return None;
        }
        let folded = fold_basic(word);
        // A second question is not part of a title. Keep the full
        // question on the normal path rather than cutting it in half.
        if conjunction
            && match lang {
                "en" => matches!(folded.as_str(), "when" | "where" | "why" | "how" | "who"),
                "es" => matches!(
                    folded.as_str(),
                    "cuando" | "donde" | "como" | "quien" | "por"
                ),
                "pt" => matches!(folded.as_str(), "quando" | "onde" | "como" | "quem" | "por"),
                "it" => matches!(
                    folded.as_str(),
                    "quando" | "dove" | "come" | "chi" | "perche"
                ),
                "fr" => matches!(
                    folded.as_str(),
                    "quand" | "ou" | "comment" | "qui" | "pourquoi"
                ),
                "de" => matches!(folded.as_str(), "wann" | "wo" | "wie" | "wer" | "warum"),
                _ => false,
            }
        {
            return None;
        }
        conjunction = matches!(folded.as_str(), "and" | "y" | "e" | "et" | "und");
        if matches!(
            folded.as_str(),
            "vs" | "versus"
                | "not"
                | "never"
                | "without"
                | "except"
                | "no"
                | "sin"
                | "nao"
                | "sem"
                | "sans"
                | "pas"
                | "non"
                | "senza"
                | "nicht"
                | "ohne"
        ) || (index == 0
            && matches!(
                folded.as_str(),
                "for"
                    | "in"
                    | "at"
                    | "with"
                    | "on"
                    | "para"
                    | "por"
                    | "en"
                    | "con"
                    | "per"
                    | "com"
                    | "pour"
                    | "dans"
                    | "avec"
                    | "mit"
                    | "fur"
                    | "bei"
            ))
        {
            return None;
        }
        significant |= word.chars().filter(|c| c.is_alphanumeric()).count() >= 3
            && !matches!(
                folded.as_str(),
                "the"
                    | "this"
                    | "that"
                    | "his"
                    | "her"
                    | "una"
                    | "uno"
                    | "los"
                    | "las"
                    | "les"
                    | "des"
                    | "das"
                    | "der"
                    | "die"
                    | "ein"
                    | "eine"
                    | "uma"
            );
    }
    significant.then_some(object)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subjects_preserve_title_scope_and_spelling() {
        for (lang, raw, expected) in [
            (
                "es",
                "¿Quién diseñó el museo de Arte y Ciencia?",
                "el museo de Arte y Ciencia",
            ),
            (
                "en",
                "who wrote the wind in the willows",
                "the wind in the willows",
            ),
            (
                "en",
                "Who plays Orlando in As You Like It?",
                "Orlando in As You Like It",
            ),
            (
                "it",
                "Chi ha composto Le quattro stagioni?",
                "Le quattro stagioni",
            ),
            ("fr", "Qui a écrit L'Étranger ?", "L'Étranger"),
            (
                "de",
                "Wer hat die Freiheitsstatue entworfen?",
                "die Freiheitsstatue",
            ),
            (
                "de",
                "Wer baute das Berliner Schloss?",
                "das Berliner Schloss",
            ),
            (
                "pt",
                "Quem dirigiu Metrópolis em 1927?",
                "Metrópolis em 1927",
            ),
            (
                "es",
                "¿Quién inventó la cámara fotográfica?",
                "la cámara fotográfica",
            ),
        ] {
            assert_eq!(attribution_subject(raw, lang), Some(expected), "{raw}");
        }
    }

    #[test]
    fn preserves_operators_uncertainty_and_unrelated_questions() {
        for q in [
            "WHO wrote these guidelines?",
            "Who created?",
            "Who wrote the?",
            "Who created it?",
            "Who plays for Barcelona?",
            "Who wrote New York OR London",
            "Who wrote New York -London",
            "Who wrote about C++",
            "Who wrote \"Blues\"?",
            "Who is Matisse?",
            "Who was born in Toulouse?",
            "Who wrote not just one song?",
            "Who wrote New Dawn and where?",
            "Who owns the service?",
            "Who wrote site:example.com",
            "The Who plays Glasgow",
            "Who wrote foo\nbar",
        ] {
            assert_eq!(attribution_subject(q, "en"), None, "{q}");
        }
        assert!(attribution_subject("Wer hat in Bonn gearbeitet?", "de").is_none());
        assert!(attribution_subject("¿Quién diseñó el pabellón y cuándo?", "es").is_none());
        assert!(attribution_subject("Who sang Helios?", "de").is_none());
    }
}
