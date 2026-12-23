# Zero-start place evidence and contact replay

Follow-up to the independent review of `12ca679`. One structural issue and one
coverage issue are distinct:

- A preview, an OSM website tag, or a Wikidata P856 value does not authorize a
  publisher read. With no supplied URL, matching registry/index, or admitted
  publisher, the old workflow could not produce any publisher excerpts even if
  the preview was correct. It now reports this as `publisher_read_permission_required`.
- An already enabled fixed public catalog can supply its **own** typed record
  independently of publisher access. A single Photon query can return a unique
  OSM object when the normalized entity name and an explicit locality field both
  match. It reports the canonical OSM object, attribution, its representative
  coordinates, and street or postal tags when present. Its source URL is not
  opened. It does not derive facts from previews or mark a history/text facet as
  satisfied. A missing, differently named or ambiguous object yields no record.

## Offline replay: La Neomudéjar

The independent capture retained the extracted text, not the original HTML. We
replayed its three recorded lines (venue, street and postal locality) in a
reconstructed single visible contact section, and again with a false branch
boundary before the postal line. This is not a claim that the current live HTML
has the exact same structure.

| Replay (isolated HTTP fixture) | Original output | New output |
|---|---|---|
| Recorded lines kept together | No citation, `locality_unconfirmed` | One complete three-line citation with the document URL, 120 ms wall |
| Postal locality moved to another site section | — | No citation, 116 ms wall |

Unit fixtures also reject hidden streets, separate card wrappers and a different
locality; a short known address headed by `<br>` lines within one contact block
is retained. The generic quote extractor still rejects a venue name alone.

## Novel public cases

One request per entity from a fresh debug MCP process, with a 3 s request budget,
no preregistered URLs, no JS, and at least 3.2 s between calls. Wikidata was off;
no rejected source was retried and no redirect was followed. These are isolated
observations, not a population rate or a matched comparison with the earlier
release table. `First` is the typed record ready internally, not the time to a
publisher quote. Postal formatting was refined after these observations to keep
the postcode separate from the street and optional house number.

| Scope and entity | Final (ms) | First (ms) | Publisher evidence | Structured result |
|---|---:|---:|---|---|
| From zero: Rijksmuseum / Amsterdam | 536 | 378 | No publisher read | [OSM way 29989787](https://www.openstreetmap.org/way/29989787), city, coordinates and street/postal tags; no house number asserted |
| From zero: Musée d’Orsay / Paris | 252 | — | No publisher read | No unique exact Photon match; previews only |
| Domain independently admitted: Van Gogh Museum / Amsterdam | 520 | 73 | Initial HTTP redirect observed, not followed | [OSM relation 6577680](https://www.openstreetmap.org/relation/6577680), city, coordinates and street/postal tags |

From zero: **1/2 typed records**, **0/2 publisher citations** within three seconds.
Admitted-domain control: **1/1 typed record**, **0/1 publisher citations**.
The direct HTTP fixture separately shows the contact extraction fix when such a
page is available. Catalog coordinates are not a current accessibility finding,
and none of these requests establishes a complete ficha.
