//! Recalculate the public score tables using only Rust's standard library.
//! The rows contain outcome flags and grades. They cannot reconstruct a
//! search, re-score its prose, or establish that a factual claim is true.
use std::collections::{BTreeMap, BTreeSet};

type Row<const N: usize> = [&'static str; N];
const TWO: [&str; 2] = ["en", "es"];
const SIX: [&str; 6] = ["en", "es", "fr", "de", "it", "pt"];
const GRADES: [&str; 4] = ["full", "partial", "unsupported", "unclear"];

fn rows<const N: usize>(text: &'static str, expected: &str) -> Vec<Row<N>> {
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some(expected), "wrong column order");
    assert_eq!(expected.split(',').count(), N);
    lines
        .map(|s| {
            assert!(
                s.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'_' | b','))
            );
            s.split(',')
                .collect::<Vec<_>>()
                .try_into()
                .expect("column count")
        })
        .collect()
}

fn num(s: &str) -> usize {
    s.parse().expect("expected an unsigned integer")
}

fn bit(s: &str) -> usize {
    let v = num(s);
    assert!(v <= 1);
    v
}

fn panel<const N: usize>(data: &[Row<N>], group: &str, languages: &[&str], intents: usize) {
    let mut keys = BTreeSet::new();
    for row in data.iter().filter(|r| r[0] == group) {
        let i = num(row[1]);
        assert!((1..=intents).contains(&i) && languages.contains(&row[2]));
        assert!(keys.insert((i, row[2])), "duplicate position in {group}");
    }
    assert_eq!(keys.len(), languages.len() * intents);
}

fn relevant(v: &str) -> bool {
    matches!(v, "full" | "partial")
}

fn accumulate<const N: usize>(target: &mut [usize; N], values: [usize; N]) {
    for (t, x) in target.iter_mut().zip(values) {
        *t += x;
    }
}

#[derive(Default)]
struct Cards(BTreeMap<usize, (&'static str, &'static str)>);

impl Cards {
    // A missing position cannot be relevant or support the answer.
    fn grade(&mut self, values: &[&'static str]) -> (usize, usize) {
        let (id, x, y) = (num(values[0]), values[1], values[2]);
        if id == 0 {
            assert_eq!((x, y), ("absent", "absent"));
            return (0, 0);
        }
        assert!(GRADES.contains(&x) && GRADES.contains(&y));
        assert_eq!(*self.0.entry(id).or_insert((x, y)), (x, y));
        (
            usize::from(relevant(x) && relevant(y)),
            usize::from(x == "full" && y == "full"),
        )
    }
    fn binary_agreement(&self) {
        let n = self.0.len();
        let mut yes = [0; 2];
        let mut agree = 0;
        for &(x, y) in self.0.values() {
            let a = usize::from(relevant(x));
            let b = usize::from(relevant(y));
            accumulate(&mut yes, [a, b]);
            agree += usize::from(a == b);
        }
        let [a, b] = yes;
        let expected = (a * b + (n - a) * (n - b)) as f64 / (n * n) as f64;
        let kappa = (agree as f64 / n as f64 - expected) / (1.0 - expected);
        assert_eq!((agree, (kappa * 100.0).round() as usize), (680, 81));
        println!("  Binary relevance agreement {agree}/{n}, Cohen's kappa {kappa:.3}");
    }

    fn check(&self, n: usize, equal: usize) {
        assert!(self.0.keys().copied().eq(1..=n));
        assert_eq!(self.0.values().filter(|(x, y)| x == y).count(), equal);
        println!("  {n} distinct cards, {equal} identical grades");
    }
}

#[derive(Default)]
struct Comparison {
    counts: [usize; 2],
    groups: BTreeMap<usize, (isize, usize)>,
}

impl Comparison {
    fn add(&mut self, intent: usize, before: usize, after: usize, slots: usize) {
        assert!(before <= slots && after <= slots && slots > 0);
        self.counts[0] += before;
        self.counts[1] += after;
        let g = self.groups.entry(intent).or_default();
        g.0 += after as isize - before as isize;
        g.1 += slots;
    }

    fn show(&self, label: &str, expected: [usize; 2], n: usize) {
        assert_eq!(self.counts, expected, "{label}");
        let mut hist = BTreeMap::<isize, usize>::new();
        let k = self.groups.len();
        // These panels are balanced. One draw always includes all translations
        // and both rounds, where applicable, for one underlying question.
        assert!(k > 1);
        for &(change, weight) in self.groups.values() {
            assert_eq!(weight * k, n);
            *hist.entry(change).or_default() += 1;
        }
        // Exact empirical cluster bootstrap via k convolutions of the
        // observed question-level differences, with no Monte Carlo seed.
        let mut mass = BTreeMap::from([(0, 1.0)]);
        for _ in 0..k {
            let mut next = BTreeMap::new();
            for (sum, p) in mass {
                for (&diff, &count) in &hist {
                    *next.entry(sum + diff).or_insert(0.0) += p * count as f64 / k as f64;
                }
            }
            mass = next;
        }
        assert!((mass.values().sum::<f64>() - 1.0).abs() < 1e-10);
        let pp = |v: isize| v as f64 * 100.0 / n as f64;
        let quantile = |mut q: f64| {
            for (&diff, &p) in &mass {
                q -= p;
                if q <= 0.0 {
                    return pp(diff);
                }
            }
            unreachable!()
        };
        let [a, b] = self.counts;
        println!(
            "{label:<33} {a:>3} -> {b:>3} / {n:<3}   {:+6.2} pp  [{:+.2}, {:+.2}]",
            pp(b as isize - a as isize),
            quantile(0.025),
            quantile(0.975)
        );
    }
}

type Subjects = BTreeMap<usize, &'static str>;

// The two internal translations share a subject, as do the same
// questions across the three experiments using the internal panel.
fn subjects<const N: usize>(data: &[Row<N>], group: &str) -> Subjects {
    let mut subjects = Subjects::new();
    for row in data.iter().filter(|r| r[0] == group) {
        let s = subjects.entry(num(row[1])).or_insert(row[3]);
        assert_eq!(*s, row[3], "inconsistent internal subject");
    }
    subjects
}

// Output for a question is one bounded card. A qualifying preview takes
// precedence even if the body contains an easier passage to judge.
fn one_call() -> Subjects {
    let data = rows::<25>(
        include_str!("one-call.csv"),
        "suite,intent,lang,subject,observed,results,pages,unfocused,any_warning,call_ms,response_bytes,preview,body,filtered_union,card,reader_a,reader_b,first_selected,preview_rank,control_rank,body_control,body_rank,added_wikipedia,pages_matching_top2,segment",
    );
    assert_eq!(data.len(), 800);
    for (name, langs, expected, full_expected, equals) in [
        ("internal", &TWO[..], [60, 116], [48, 85], 104),
        ("external_reading", &SIX[..], [109, 214], [64, 106], 192),
    ] {
        panel(&data, name, langs, 100);
        let internal = name == "internal";
        let n = 100 * langs.len();
        let mut hit = Comparison::default();
        let mut support = Comparison::default();
        let mut cards = Cards::default();
        let mut times = vec![];
        let mut bytes = vec![];
        let mut by_lang = BTreeMap::<_, [usize; 6]>::new();
        let mut by_subject = BTreeMap::<_, [usize; 3]>::new();
        let mut page_counts = [0; 3];
        let mut usage = [0; 4];
        let mut sources = [0; 4];
        let mut selected = 0;
        let mut external = [0; 6];
        let mut segments = [[0; 2]; 2];
        let mut filtered = 0;
        let mut filtered_full_losses = 0;
        let mut added = BTreeSet::new();
        let mut added_full = BTreeSet::new();
        let mut stable_topics = [0; 5];
        for r in data.iter().filter(|r| r[0] == name) {
            let i = num(r[1]);
            let (preview, body, kept) = (bit(r[11]), bit(r[12]), bit(r[13]));
            let any = preview.max(body);
            assert_eq!(any != 0, num(r[14]) != 0);
            let (_, full) = cards.grade(&r[14..17]);
            hit.add(i, preview, any, 1);
            support.add(i, preview * full, full, 1);
            if any > preview {
                added.insert(i);
                if full == 1 {
                    added_full.insert(i);
                }
            }
            let (results, pages, unfocused) = (num(r[5]), num(r[6]), num(r[7]));
            assert!(results <= 8 && pages <= 2 && unfocused <= pages);
            assert!(body == 0 || pages > unfocused);
            assert!(preview <= kept && preview <= results);
            filtered += kept;
            filtered_full_losses += full * (1 - kept);
            sources[preview + 2 * body] += 1;
            let top3 = if internal {
                assert!(r[18..].iter().all(|v| *v == "na"));
                assert!(bit(r[17]) <= any);
                selected += bit(r[17]);
                if !matches!(r[3], "release" | "news") {
                    accumulate(&mut stable_topics, [1, preview, any, preview * full, full]);
                }
                accumulate(by_subject.entry(r[3]).or_default(), [1, any, full]);
                0
            } else {
                assert_eq!((r[3], r[17]), ("entity", "na"));
                let (rank, control, body_control, index, wiki, urls, segment) = (
                    num(r[18]),
                    num(r[19]),
                    bit(r[20]),
                    num(r[21]),
                    bit(r[22]),
                    num(r[23]),
                    num(r[24]),
                );
                assert!(rank <= results && control <= results && index <= pages && urls <= pages);
                assert!(body_control == 0 || pages > unfocused);
                assert_eq!((rank > 0, index > 0), (preview == 1, body == 1));
                assert!(wiki <= any - preview);
                if segment > 0 {
                    accumulate(&mut segments[segment - 1], [1, any - preview]);
                }
                assert_eq!(segment > 0, bit(r[4]) == 1);
                let first_three = usize::from((1..=3).contains(&rank));
                accumulate(
                    &mut external,
                    [
                        first_three,
                        usize::from(control != 0),
                        body_control,
                        usize::from(index == 1 && preview == 0),
                        wiki,
                        urls,
                    ],
                );
                first_three
            };
            accumulate(
                by_lang.entry(r[2]).or_default(),
                [top3, preview, any, preview * full, full, kept],
            );
            if bit(r[4]) == 0 {
                assert_eq!((name, r[2]), ("external_reading", "es"));
                assert!(r[5..15].iter().chain(&r[18..]).all(|s| *s == "0"));
                continue;
            }
            assert!(num(r[10]) > 0);
            times.push(num(r[9]));
            bytes.push(num(r[10]));
            page_counts[pages] += 1;
            accumulate(
                &mut usage,
                [pages, unfocused, usize::from(results == 0), bit(r[8])],
            );
        }
        hit.show(&format!("One call, {name}, match"), expected, n);
        support.show(&format!("One call, {name}, full"), full_expected, n);
        cards.check(expected[1], equals);
        let added_questions = [added.len(), added_full.len()];
        assert_eq!(added_questions, if internal { [39, 27] } else { [52, 23] });
        println!(
            "  Questions with gains, {} matches and {} full",
            added.len(),
            added_full.len()
        );
        let [pages, unfocused, empty, warned] = usage;
        assert_eq!(
            (times.len(), usage, page_counts),
            if internal {
                (200, [328, 1, 14, 130], [17, 38, 145])
            } else {
                (599, [875, 3, 97, 387], [107, 109, 383])
            }
        );
        println!(
            "  {} replies, {pages} pages, {unfocused} unfocused, {empty} empty, {warned} with warnings",
            times.len()
        );
        println!("  Replies with 0/1/2 pages {page_counts:?}, {filtered} matches after filtering");
        times.sort_unstable();
        bytes.sort_unstable();
        let pct = |v: &[usize], p: usize| v[(v.len() * p).div_ceil(100) - 1];
        let stats = [pct(&times, 50), pct(&times, 95), pct(&bytes, 50)];
        assert_eq!(
            stats,
            if internal {
                [1166, 2828, 12107]
            } else {
                [1379, 3452, 9989]
            }
        );
        println!(
            "  p50 {} ms, p95 {} ms, p50 {} bytes",
            stats[0], stats[1], stats[2]
        );
        if internal {
            assert_eq!(
                (sources, selected, filtered, filtered_full_losses),
                ([84, 21, 56, 39], 111, 113, 1)
            );
            assert_eq!(stable_topics, [170, 43, 97, 34, 70]);
            println!(
                "  Neither / preview only / body only / both {sources:?}, first selection {selected}"
            );
            let [count, first, all, first_full, all_full] = stable_topics;
            println!(
                "  Without news and releases, match {first} -> {all}, full {first_full} -> {all_full} / {count}"
            );
            println!("  Filtering loses {filtered_full_losses} previously fully supported case");
        } else {
            assert_eq!(external, [89, 0, 1, 75, 90, 692]);
            assert_eq!(segments, [[290, 54], [309, 51]]);
            assert_eq!((filtered, filtered_full_losses), (214, 0));
            let [top3, cn, cb, first, wiki, urls] = external;
            println!("  Top three {top3}, unrelated name in previews {cn}, in bodies {cb}");
            println!(
                "  Gains on first page {first}, from Wikipedia {wiki}, pages matching first two URLs {urls}"
            );
            for [observed, extra] in segments {
                println!("  Segment adds {extra}/{observed}");
            }
        }
        let counts: &[[usize; 6]] = if internal {
            &[[0, 37, 67, 27, 47, 64], [0, 23, 49, 21, 38, 49]]
        } else {
            &[
                [32, 40, 65, 27, 38, 65],
                [15, 17, 32, 11, 19, 32],
                [13, 17, 40, 10, 16, 40],
                [11, 14, 27, 5, 11, 27],
                [10, 11, 28, 6, 13, 28],
                [8, 10, 22, 5, 9, 22],
            ]
        };
        for (&lang, &v) in langs.iter().zip(counts) {
            assert_eq!(by_lang[lang], v);
            let [t, p, b, fp, fb, k] = v;
            let top = if internal {
                String::new()
            } else {
                format!("top three {t:>2}   ")
            };
            println!(
                "  {lang}   {top}match {p:>2} -> {b:>2}     full {fp:>2} -> {fb:>2}   filtered {k:>2}  / 100"
            );
        }
        if internal {
            let topics = BTreeMap::from([
                ("tech", [52, 34, 22]),
                ("fact", [32, 27, 25]),
                ("science", [18, 7, 6]),
                ("health", [14, 5, 3]),
                ("legal", [14, 3, 2]),
                ("travel", [24, 13, 6]),
                ("product", [16, 8, 6]),
                ("news", [14, 3, 1]),
                ("release", [16, 16, 14]),
            ]);
            assert_eq!(by_subject, topics);
            for (key, [n, hits, joint]) in by_subject {
                println!("  {key:<10} match {hits:>2}  full {joint:>2} / {n}");
            }
        }
    }
    subjects(&data, "internal")
}
fn separate_reads(internal: &Subjects) {
    let data = rows::<16>(
        include_str!("separate-reads.csv"),
        "suite,intent,lang,subject,start_a,start_b,package_a,package_b,start_a_attempts,start_a_reads,start_b_attempts,start_b_reads,package_a_attempts,package_a_reads,package_b_attempts,package_b_reads",
    );
    assert_eq!(data.len(), 260);
    assert_eq!(&subjects(&data, "internal"), internal);
    for (name, langs, n, expected, stable) in [
        ("internal", &TWO[..], 100, [88, 89, 119, 118], [32, 3]),
        ("six", &SIX[..], 10, [39, 39, 38, 38], [3, 4]),
    ] {
        panel(&data, name, langs, n);
        let mut both = Comparison::default();
        let mut totals = [0; 4];
        let mut same = [0; 2];
        let mut reads = [[0; 2]; 4];
        let mut langs_totals = BTreeMap::<_, [usize; 4]>::new();
        for r in data.iter().filter(|x| x[0] == name) {
            let v = [bit(r[4]), bit(r[5]), bit(r[6]), bit(r[7])];
            accumulate(&mut totals, v);
            accumulate(langs_totals.entry(r[2]).or_default(), v);
            for (counts, &[tried, read]) in reads.iter_mut().zip(r[8..].as_chunks::<2>().0) {
                let (attempts, pages) = (num(tried), num(read));
                assert!(pages <= attempts && attempts <= 3);
                accumulate(counts, [pages, attempts]);
            }
            both.add(num(r[1]), v[0] + v[1], v[2] + v[3], 2);
            same[0] += usize::from(v == [0, 0, 1, 1]);
            same[1] += usize::from(v == [1, 1, 0, 0]);
        }
        assert_eq!(totals, expected);
        assert_eq!(same, stable);
        let [a, b, c, d] = totals;
        let expected_reads = if name == "internal" {
            [[479, 525], [478, 525], [484, 521], [482, 516]]
        } else {
            [[161, 168], [161, 168], [159, 164], [163, 167]]
        };
        assert_eq!(reads, expected_reads);
        both.show(
            &format!("Separate reads, {name}"),
            [a + b, c + d],
            2 * langs.len() * n,
        );
        println!(
            "  First selection in two rounds {a}/{b} -> {c}/{d}, {} stable gains, {} stable losses",
            same[0], same[1]
        );
        let pages = reads.map(|[p, a]| format!("{p}/{a}"));
        println!(
            "  Pages read per attempt {} and {} -> {} and {}",
            pages[0], pages[1], pages[2], pages[3]
        );
        for lang in langs {
            let [a, b, c, d] = langs_totals[lang];
            println!("  {lang}   selections {a}/{b} -> {c}/{d}, out of {n} per round");
        }
    }
}

fn relevance(internal: &Subjects) {
    let data = rows::<19>(
        include_str!("relevance.csv"),
        "build,intent,lang,subject,rank1_card,rank1_a,rank1_b,rank1_proxy,rank1_empty_or_path,rank2_card,rank2_a,rank2_b,rank2_proxy,rank2_empty_or_path,rank3_card,rank3_a,rank3_b,rank3_proxy,rank3_empty_or_path",
    );
    assert_eq!(data.len(), 400);
    assert_eq!(&subjects(&data, "start"), internal);
    assert_eq!(&subjects(&data, "package"), internal);
    let mut scores = BTreeMap::<_, [[usize; 3]; 2]>::new();
    let mut cards = Cards::default();
    let mut returned = [0; 2];
    let mut proxy = [[0; 2]; 2];
    let mut assigned = [[0; 2]; 2];
    let mut visible = [[0; 2]; 2];
    let mut thin = BTreeMap::new();
    for (i, build) in ["start", "package"].into_iter().enumerate() {
        panel(&data, build, &TWO, 100);
        for r in data.iter().filter(|r| r[0] == build) {
            let t = &mut scores.entry((num(r[1]), r[2], r[3])).or_default()[i];
            let mut gap = false;
            let mut supports = 0;
            for x in r[4..].as_chunks::<5>().0 {
                let (relevant_slot, full) = cards.grade(&x[..3]);
                let (old, empty_or_path) = (bit(x[3]), bit(x[4]));
                if num(x[0]) == 0 {
                    assert_eq!((old, empty_or_path), (0, 0));
                    gap = true;
                    continue;
                }
                assert!(!gap);
                assert_eq!(
                    *thin.entry(num(x[0])).or_insert(empty_or_path),
                    empty_or_path
                );
                returned[i] += 1;
                t[0] += relevant_slot;
                t[1] = t[1].max(relevant_slot);
                t[2] = t[2].max(full);
                accumulate(&mut proxy[i], [old, old * (1 - relevant_slot)]);
                accumulate(
                    &mut assigned[i],
                    [usize::from(relevant(x[1])), usize::from(relevant(x[2]))],
                );
                if empty_or_path == 0 {
                    visible[i][0] += relevant_slot;
                    supports = supports.max(full);
                }
            }
            visible[i][1] += supports;
        }
    }
    assert_eq!(returned, [525, 516]);
    assert_eq!(scores.len(), 200);
    let mut slots = Comparison::default();
    let mut any = Comparison::default();
    let mut full = Comparison::default();
    let mut by_lang = BTreeMap::<_, [[usize; 3]; 2]>::new();
    let mut stable = [[0; 3]; 2];
    let mut moves = [0; 2];
    for ((i, lang, subject), [a, b]) in scores {
        slots.add(i, a[0], b[0], 3);
        any.add(i, a[1], b[1], 1);
        full.add(i, a[2], b[2], 1);
        accumulate(
            &mut moves,
            [usize::from(b[2] > a[2]), usize::from(a[2] > b[2])],
        );
        for (j, v) in [a, b].into_iter().enumerate() {
            accumulate(&mut by_lang.entry(lang).or_default()[j], v);
            if !matches!(subject, "news" | "release") {
                accumulate(&mut stable[j], [1, v[0], v[2]]);
            }
        }
    }
    slots.show("Top three, relevant positions", [173, 225], 600);
    any.show("Top three, queries relevant", [106, 138], 200);
    full.show("Top three, queries full", [38, 57], 200);
    cards.check(750, 667);
    cards.binary_agreement();
    assert_eq!(moves, [21, 2]);
    assert_eq!(proxy, [[317, 183], [349, 164]]);
    assert_eq!(assigned, [[223, 179], [266, 231]]);
    assert_eq!(visible, [[160, 38], [191, 57]]);
    assert_eq!(stable, [[170, 154, 35], [170, 191, 40]]);
    for (lang, expected) in [("en", [122, 141, 27, 35]), ("es", [51, 84, 11, 22])] {
        let [[a, b, c], [d, e, f]] = by_lang[lang];
        assert_eq!([a, d, c, f], expected);
        println!(
            "  {lang}   relevant positions {a} -> {d} / 300, queries relevant {b} -> {e}, full {c} -> {f} / 100"
        );
    }
    for (i, build) in ["start", "package"].into_iter().enumerate() {
        let [old, only] = proxy[i];
        let [a, b] = assigned[i];
        let [kept, supported] = visible[i];
        let [n, rel, joint] = stable[i];
        println!(
            "  {build} returned {}, relevant by reader {a} and {b} / 600",
            returned[i]
        );
        println!(
            "    Historical proxy {old} / 600 ({:.1}%), {only} without joint relevance",
            old as f64 / 6.0
        );
        println!(
            "    Excluding empty snippets and paths, {kept}/600 relevant, {supported}/200 full"
        );
        println!(
            "    Without news and releases, {rel}/{} relevant, {joint}/{n} full",
            3 * n
        );
    }
}

fn external_pairs() {
    let data = rows::<15>(
        include_str!("external-pairs.csv"),
        "suite,intent,lang,early_n,early_rank,early_control,early_card,early_a,early_b,later_n,later_rank,later_control,later_card,later_a,later_b",
    );
    assert_eq!(data.len(), 600);
    panel(&data, "external_pairs", &SIX, 100);
    let mut by_lang = BTreeMap::<_, [[usize; 2]; 2]>::new();
    let mut controls = [0; 2];
    let mut summary = [[0; 2]; 2];
    let mut cards = Cards::default();
    let mut match3 = Comparison::default();
    let mut support = Comparison::default();
    let mut empty = Comparison::default();
    for r in data {
        let i = num(r[1]);
        let mut positions = [[0; 3]; 2];
        for (j, (pair, x)) in positions
            .iter_mut()
            .zip(r[3..].as_chunks::<6>().0)
            .enumerate()
        {
            let (n, rank, control) = (num(x[0]), num(x[1]), num(x[2]));
            assert!(n <= 8 && rank <= n && control <= n);
            let matched = (1..=3).contains(&rank);
            controls[j] += usize::from((1..=3).contains(&control));
            accumulate(
                &mut summary[j],
                [usize::from(rank == 1), usize::from(rank > 0)],
            );
            assert_eq!(matched, num(x[3]) > 0);
            *pair = [
                usize::from(matched),
                cards.grade(&x[3..]).1,
                usize::from(n == 0),
            ];
            accumulate(&mut by_lang.entry(r[2]).or_default()[j], [pair[0], pair[1]]);
        }
        let [a, b] = positions;
        match3.add(i, a[0], b[0], 1);
        support.add(i, a[1], b[1], 1);
        empty.add(i, a[2], b[2], 1);
    }
    match3.show("External pairs, name in top three", [96, 140], 600);
    support.show("External pairs, full", [55, 88], 600);
    empty.show("External pairs, empty", [116, 89], 600);
    cards.check(158, 141);
    assert_eq!(controls, [0, 0]);
    assert_eq!(summary, [[52, 108], [80, 156]]);
    println!(
        "  First rank {} -> {}, top eight {} -> {}, unrelated control in top three {} -> {}",
        summary[0][0], summary[1][0], summary[0][1], summary[1][1], controls[0], controls[1]
    );
    let counts = [
        [33, 40, 18, 24],
        [15, 24, 9, 17],
        [9, 21, 3, 11],
        [11, 18, 8, 13],
        [14, 17, 5, 8],
        [14, 20, 12, 15],
    ];
    for (lang, expected) in SIX.into_iter().zip(counts) {
        let [[a, b], [c, d]] = by_lang[lang];
        assert_eq!([a, c, b, d], expected);
        println!("  {lang}   match {a:>2} -> {c:>2}     full {b:>2} -> {d:>2} / 100");
    }
}

fn main() {
    println!("Paired changes with 95% empirical bootstrap intervals by question");
    let internal = one_call();
    separate_reads(&internal);
    relevance(&internal);
    external_pairs();
}
