# Place-locality verification follow-up

This addresses two false positives found in the independent replay of `b3b2add`.
Publisher attribution, authorization to read a URL, and proof that a named venue
is in the requested municipality are independent. None substitutes for another.

## Offline regression replay

I ran the real CLI against the prior captures and synthetic HTTP/HTTPS fixtures
in a network namespace with only loopback, no default route and a fixture CA
trusted only for that process. The host retained its normal DNS/TLS configuration.
**34 scenarios passed**; no public provider or publisher was contacted.

| Fixture | New behavior | Wall time in fixture |
|---|---|---:|
| Quito venue narrative plus Madrid readers, even without requested facets | `locality_unconfirmed`; selected lead reported as unverified, no excerpt or first-evidence timestamp | 75 ms |
| Venue explicitly states that it is located in Madrid | Same-unit placement excerpt retained | 75 ms |
| The same venue declares both Quito and Madrid | `locality_conflict`, no excerpt | 78 ms |
| Reconstructed Madrid contact: name, street and postal locality in one visible section | Complete original multiline excerpt, without inventing another facet | 79 ms |
| Same address lines split between sections | `locality_unconfirmed`, no excerpt | 79 ms |
| Photon: city Rotterdam, district Amsterdam; requested municipality Amsterdam | `unverified_place` / `city_conflict`, both reported geographic levels, no coordinates or address | 50 ms |
| Photon: city Amsterdam, district Centrum | One attributed record with the matching city and separate district | 52 ms |
| Photon: missing city, matching district | `city_unconfirmed`, no record | 49 ms |
| Photon: two different IDs in the requested city, or one ID with conflicting observations | `ambiguous_match` or `conflicting_object`, no records | 49 ms |
| Photon: equal venue names in two explicitly different cities | Only the matching municipality qualifies; the other is retained as an unverified homonym | 51 ms |

A webpage can still report an inaccurate address or location. These rules
check the relationship expressed in bounded, readable evidence, not the physical
world, and reject matches that depend on bare mentions or inherited headings.
They can omit correct sources where the location is implicit, expressed in an
unsupported form, or absent from the extracted window. The address replay
reconstructs the structure because the original capture did not retain the DOM.
Photon's `city` is required for municipality matching; this workflow does not
reinterpret a municipal request as a district request. These are fixture
latencies, not live coverage, a 3 s Internet SLA, or a completeness claim.

Local loopback-only Rust suites: 520 passed and one ignored (no impersonation).
The frozen evaluator matched all 54 legacy cases without changes.
