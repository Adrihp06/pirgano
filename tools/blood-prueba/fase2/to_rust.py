"""Translate the pure part of the Blood reader to Rust, line by line, to compare languages with one design.

Usage: python3 -I to_rust.py BLOOD_DIR OUT.rs
It only knows the syntax these files use; `rust/src/arena/base.rs` has the small types they need.
"""
import re, sys

src, out = sys.argv[1], sys.argv[2]
FILES = ["tables", "dom", "tokens", "tree", "markdown", "clean"]
TOK = re.compile(r'''(?P<com>//[^\n]*)|(?P<raw>r"[^"]*")|(?P<str>"(?:\\.|[^"\\])*")|(?P<chr>'(?:\\.|[^'\\])')|(?P<num>0x[0-9A-Fa-f_]+(?:u\d+)?|\d[\d_]*(?:\.\d+)?(?:u\d+)?)|(?P<id>[A-Za-z_][A-Za-z_0-9]*)|(?P<op>\.\.|=>|->|==|!=|<=|>=|&&|\|\||<<|>>|[-+*/|&^]=|\?\?|[-+*/%=<>!&|^~.,:;()\[\]{}@?])|(?P<nl>\n)|(?P<ws>[ \t]+)''')
REF = {"Tables", "Cell", "Regex", "Dom", "Names", "Tree", "Rules", "Part"}
COPY = {"Placed", "Slot", "Node", "Attr", "Tag", "CharRef", "Ctx", "Format"}
PRIM = {"u8", "u32", "u64", "bool"}
BIN = {"&&", "||", "+", "*", "/", "%", "==", "!=", "<", ">", "<=", ">=", "|", "&", "^", "=", "+=", "-=", "|=", "=>", "->", ".", "<<", ">>", "-", ","}

class G:
    def __init__(self, kind, items): self.kind, self.items = kind, items

def lex(text):
    toks, at = [], 0
    while at < len(text):
        m = TOK.match(text, at)
        assert m, text[at:at + 60]
        at = m.end()
        if m.lastgroup not in ("ws", "com"): toks.append((m.lastgroup, m.group()))
    return toks

def tree(toks):
    stack = [G("top", [])]
    for t in toks:
        if t[0] == "op" and t[1] in "([{": stack.append(G(t[1], []))
        elif t[0] == "op" and t[1] in ")]}":
            g = stack.pop(); stack[-1].items.append(g)
        else: stack[-1].items.append(t)
    assert len(stack) == 1
    return stack[0].items

def isop(x, *v): return isinstance(x, tuple) and x[1] in v and x[0] in ("op", "id")
def isnl(x): return isinstance(x, tuple) and x[0] == "nl"

def split(items, seps=(",",), nl=False):
    parts, cur = [], []
    for k, x in enumerate(items):
        if isop(x, *seps) or (nl and isnl(x) and not joins(items, k, cur)):
            if cur: parts.append(cur)
            cur = []
        elif not isnl(x): cur.append(x)
    if cur: parts.append(cur)
    return parts

def joins(items, k, cur):
    nxt = next((x for x in items[k + 1:] if not isnl(x)), None)
    if nxt is None or not cur: return False
    if isinstance(nxt, tuple) and nxt[0] == "op" and nxt[1] in BIN - {"-", "*", "&"}: return True
    if isop(nxt, "else"): return True
    return isinstance(cur[-1], tuple) and cur[-1][0] == "op" and cur[-1][1] in BIN - {">", ">>"}

def typ(items, param=False):
    items = [x for x in items if not isnl(x)]
    if isinstance(items[0], G):
        g = items[0]
        if g.kind == "(": return "(" + ", ".join(typ(p) for p in split(g.items)) + ")"
        parts = split(g.items, (";",))
        if len(parts) == 2:
            inner = "S<'static>" if isop(parts[0][0], "str") else typ(parts[0])
            return f"A<{inner}, {parts[1][0][1]}>"
        assert g.items[0][1] == "u8"
        return "S<'_>"
    text = "".join(x[1] for x in items if isinstance(x, tuple))
    if text == "viewstr": return "S<'_>"
    if text == "str": return "S<'_>" if param else "Bytes"
    if text.startswith("Vec<"): return "V<" + typ(items[2:-1] if items[-1][1] != ">>" else items[2:-1] + [("op", ">")]) + ">"
    return text

class Fn:
    muts, params = set(), {}
CUR = Fn()
SIGS = {"is_match": ["ref", "val"], "find_all": ["ref", "val"]}

def strlit(t):
    return "lit(" + t.replace("$$", "$") + ")"

def expr(items):
    items = [x for x in items if not isnl(x)]
    o, i, pending_match = [], 0, False
    header = False
    while i < len(items):
        x = items[i]
        prev = items[i - 1] if i else None
        after_value = (isinstance(prev, G) and prev.kind != "{") or (isinstance(prev, tuple) and (prev[0] in ("num", "str") or (prev[0] == "id" and prev[1] not in ("in", "return", "if", "while", "match", "mut", "move", "else"))))
        if isinstance(x, G):
            if x.kind == "(":
                if after_value:
                    name = prev[1] if isinstance(prev, tuple) else ""
                    o.append("(" + ", ".join(args(name, split(x.items))) + ")")
                else:
                    parts = split(x.items)
                    trail = "," if len(parts) == 1 and any(isop(q, ",") for q in x.items) else ""
                    o.append("(" + ", ".join(expr(p) for p in parts) + trail + ")")
            elif x.kind == "[":
                if after_value:
                    k = next((n for n, q in enumerate(x.items) if isop(q, "..")), None)
                    if k is None: o.append("[" + expr(x.items) + "]")
                    else:
                        a, b = x.items[:k], x.items[k + 1:]
                        o.append(".sub(" + (expr(a) if a else "0") + ", " + (expr(b) if b else "u64::MAX") + ")")
                else:
                    parts = split(x.items)
                    o.append("V::new()" if not parts else "V(vec![" + ", ".join(expr(p) for p in parts) + "])")
            else:
                if pending_match:
                    o.append("{" + " ".join(arm(p) for p in split(x.items, (), nl=True)) + "}")
                    pending_match = False
                elif isinstance(prev, tuple) and prev[0] == "id" and re.match(r"[A-Z][a-z]", prev[1]):
                    fields = []
                    spread = False
                    for p in split(x.items, (",",), nl=True):
                        if isop(p[0], ".."):
                            fields.append(".." + expr(p[1:]))
                            spread = True
                            continue
                        fields.append(p[0][1] + ": " + expr(p[2:]) if len(p) > 1 else p[0][1])
                    if not spread: fields.append("..Default::default()")
                    o.append("{" + ", ".join(fields) + "}")
                else: o.append(block(x))
        else:
            k, v = x
            if k == "chr": o.append("b" + v)
            elif k == "str": o.append(strlit(v))
            elif v == "~": o.append("!")
            elif k == "raw": o.append("r#" + v[1:] + "#")
            elif v == "match": o.append("match"); pending_match = True
            elif v == "move": pass
            elif v == "view": o.append("&")
            elif v == "mut":
                n = items[i + 1][1]
                deref = n in CUR.muts and not (i + 2 < len(items) and isop(items[i + 2], "."))
                o.append("&mut " + ("*" if deref else ""))
            elif v == "??":
                break  # the base types return the plain value
            elif v == "in":
                rest = items[i + 1:]
                stop = next(n for n, q in enumerate(rest) if isinstance(q, G) and q.kind == "{")
                it = rest[:stop]
                if any(isop(q, "..") for q in it): o.append("in " + expr(it))
                elif isinstance(it[-1], G) and isop(it[-2], "all"): o.append("in " + expr(it))
                else: o.append("in (" + expr(it) + ").it()")
                i += stop + 1
                continue
            elif v == "." and isinstance(prev, tuple) and re.fullmatch(r"[A-Z][a-z]\w*|V", prev[1]): o.append("::")
            elif k == "id" and v in CUR.params and CUR.params[v] == "copy" and v in CUR.muts and (i + 1 >= len(items) or not isop(items[i + 1], ".")) and not (prev and isop(prev, "mut", ".")):
                o.append("*" + v)
            else: o.append(v)
        i += 1
    return join(o)

def join(o):
    s = ""
    for t in o:
        if s and (t[0] in ".([" and not s.endswith((" ", "=")) and t[:2] != ".." or t == "::"): s += t
        elif s.endswith(("::", ".")) and not s.endswith(".."): s += t
        elif s.endswith("*") and not s.endswith(" *"): s += " " + t
        else: s += " " + t
    return s.strip()

def args(name, parts):
    sig = SIGS.get(name)
    res = []
    for n, p in enumerate(parts):
        e = expr(p)
        kind = sig[n] if sig and n < len(sig) else ""
        if kind == "ref" and not isop(p[0], "mut", "move"): e = "&" + (e if len(p) == 1 or all(isinstance(q, tuple) for q in p) else f"({e})")
        elif name in ("eq", "push_bytes", "push_str", "starts_with", "ends_with"): e = f"&({e})"
        elif kind == "S": e = f"({e}).s()"
        res.append(e)
    return res

def arm(p):
    k = next(n for n, q in enumerate(p) if isop(q, "=>"))
    pat = " ".join(("b" if q[0] == "chr" else "") + q[1] for q in p[:k])
    return f"{pat} => {expr(p[k + 1:])},"

def stmt(p):
    if isop(p[0], "let"):
        eq = next(n for n, q in enumerate(p) if isop(q, "="))
        left, right = p[1:eq], p[eq + 1:]
        if isinstance(left[0], G): return "let (" + ", ".join("mut " + q[0][1] for q in split(left[0].items)) + ") = " + expr(right)
        t = ""
        if len(left) > 1:
            ty = typ(left[2:])
            t = "" if ty in ("Bytes", "S<'_>") else ": " + ty
        name = left[0][1]
        e = expr(right)
        if t == ": V<V<Part>>" or t == ": V<Part>": pass
        CUR.muts.discard(name)
        return f"let {'' if name == '_' else 'mut '}{name}{t} = {e}"
    return expr(p)

def block(g):
    parts = split(g.items, (";",), nl=True)
    res = []
    for n, p in enumerate(parts):
        s = stmt(p)
        last = n == len(parts) - 1
        res.append(s + ("" if last and not isop(p[0], "let") else ";"))
    return "{" + "\n".join(res) + "}"

def params(g):
    res = []
    for p in split(g.items):
        mut = isop(p[0], "mut"); own = isop(p[0], "move")
        q = p[1:] if mut or own else p
        t = typ(q[2:], param=True)
        base = t.split("<")[0]
        if mut: kind, text = ("copy" if base in COPY else "mut"), "&mut " + t
        elif own: kind, text = "own", t
        elif base in REF | {"Bytes", "V"}: kind, text = "ref", "&" + t
        elif base == "S": kind, text = "S", t
        else: kind, text = "val", t
        res.append((q[0][1], kind, mut, text))
    return res

def main():
    items = []
    for f in FILES:
        t = open(f"{src}/{f}.blood").read()
        for a, b in PATCHES: t = t.replace(a, b)
        items += tree(lex(t)) + [("nl", "\n")]
    decls, i = [], 0
    while i < len(items):
        x = items[i]
        if isop(x, "namespace"): i += 2
        elif isop(x, "@"): i += 3
        elif isop(x, "const"):
            j = i
            while not isnl(items[j]) or isop(items[j - 1], "="): j += 1
            decls.append(("const", items[i:j])); i = j
        elif isop(x, "struct"): decls.append(("struct", items[i + 1][1], items[i + 2])); i += 3
        elif isop(x, "fn"):
            owner, name, j = None, items[i + 1][1], i + 2
            if isop(items[j], "."): owner, name, j = name, items[j + 1][1], j + 2
            ps = params(items[j]); ret = []; j += 1
            if isop(items[j], "->"):
                j += 1
                while not (isinstance(items[j], G) and items[j].kind == "{") and not isop(items[j], "from", "fails"): ret.append(items[j]); j += 1
            while isop(items[j], "from", "fails"): j += 2
            decls.append(("fn", owner, name, ps, ret, items[j])); i = j + 1
        else: i += 1
    for d in decls:
        if d[0] == "fn":
            kinds = [p[1] for p in d[3]]
            SIGS[d[2]] = kinds[1:] if d[1] and d[2] != "new" else kinds
    SIGS.pop("push", None)
    o = ["//! Generated by to_rust.py from the Blood reader. Do not edit.", "#![allow(warnings)]", "#![allow(clippy::all)]", "use super::base::*;"]
    for d in decls:
        if d[0] == "const":
            name, t, val = d[1][1][1], typ(d[1][3:next(n for n, q in enumerate(d[1]) if isop(q, "="))]), d[1][next(n for n, q in enumerate(d[1]) if isop(q, "=")) + 1:]
            val = [q for q in val if not isnl(q)]
            if t.startswith("A<"): o.append(f"static {name}: {t} = A([" + ", ".join(expr(p) for p in split(val[0].items)) + "]);")
            elif t == "Bytes": o.append(f"const {name}: &str = {val[0][1]};")
            else: o.append(f"const {name}: {t} = {expr(val)};")
        elif d[0] == "struct":
            fs, ds = [], []
            for p in split(d[2].items, (",",), nl=True):
                eq = next((n for n, q in enumerate(p) if isop(q, "=")), None)
                t = typ(p[2:eq])
                fs.append(f"pub {p[0][1]}: {t}")
                v = expr(p[eq + 1:]) if eq else ""
                ds.append(f"{p[0][1]}: " + (v if v and t != "Bytes" else "Default::default()"))
            if d[1] == "Rules": o.append("pub struct Rules {" + ", ".join(fs) + "}"); continue
            o.append(("#[derive(Clone, Copy)] " if d[1] in COPY else "") + f"pub struct {d[1]} {{" + ", ".join(fs) + "}")
            o.append(f"impl Default for {d[1]} {{ fn default() -> Self {{ {d[1]} {{" + ", ".join(ds) + "} } }")
        else:
            _, owner, name, ps, ret, body = d
            CUR.muts = {p[0] for p in ps if p[2]}
            CUR.params = {p[0]: p[1] for p in ps}
            r = " -> " + typ(ret) if ret else ""
            b = block(body)
            if owner and name != "new":
                n, kind, mut, _t = ps[0]
                b = f"{{ let {n if not n.startswith('_') else '_' + n} = self; {b} }}"
                sig = ", ".join(["&mut self" if mut else "&self"] + [f"{p[0]}: {p[3]}" for p in ps[1:]])
                o.append(f"impl {owner} {{ pub fn {name}({sig}){r} {b} }}")
            elif owner: o.append(f"impl {owner} {{ pub fn new({', '.join(f'{p[0]}: {p[3]}' for p in ps)}){r} {b} }}")
            else: o.append(f"pub fn {name}({', '.join(f'{p[0]}: {p[3]}' for p in ps)}){r} {b}")
    text = "\n".join(o)
    for a, b in AFTER:
        assert a in text, a
        text = text.replace(a, b)
    open(out, "w").write(text)

PATCHES = [
    ("(h ^ b.to_u32()) * 16777619", "(h ^ b.to_u32()).wrapping_mul(16777619)"), ("(h ^ 59) * 16777619", "(h ^ 59).wrapping_mul(16777619)"),
    ("std.bytes.Bytes", "Bytes"), ("std.bytes.", ""), ("std.num.", ""), ("std.text.from_utf8_lossy", "lossy"),
    ("std.crypto.", ""), ("std.mem.replace(mut now, [])", "take(mut now)"), ("regex.Matcher.compile(", "Regex.new("), (", regex.CompileOptions {})?", ")"),
    ("regex.Matcher", "Regex"), ("regex.is_match_bytes", "is_match"), ("regex.find_all_bytes", "find_all"), ("Vec.", "V."),
    ("charset_param(t.dom.value(a)) is .Some(_)", "names_charset(t.dom.value(a))"),
    ("n.key, s)", "n.key, view s)"), ("n.key, n.extra[i])", "n.key, view n.extra[i])"),
    ("std.mem.replace(mut t.pending, Bytes.new())", "t.pending.take()"), ("ids[0].", "ids[0u64]."), ("placed[y][0]", "placed[y][0u64]"), ("s[0] >= 9 && s[0] <= 13", "s[0u64] >= 9u8 && s[0u64] <= 13u8"),
    ("in t.open {", "in t.open.all() {"), ("in p.attrs {", "in p.attrs.all() {"), ("in widths {", "in widths.all() {"), ("for x in all {", "for x in all.all() {"),
    ("t.formats[t.format_at(entry.node)].node = copy", "let k = t.format_at(entry.node)\n t.formats[k].node = copy"),
    ("t.templates[t.templates.len() - 1] = m", "let k = t.templates.len() - 1\n t.templates[k] = m"),
    ("out = add\n", "out.set(add)\n"),
    ("fail BadSelector { text: s.clone() }", "return bad()"), ("parse_selector(selector, mut names)?", "parse_selector(selector, mut names)"),
    ("ATOM_NAMES[a] < ATOM_NAMES[b]", "less(view ATOM_NAMES[a], view ATOM_NAMES[b])"), ("ATOM_NAMES[a] < n.extra[b - ATOMS]", "less(view ATOM_NAMES[a], view n.extra[b - ATOMS])"),
    ("n.extra[a - ATOMS] < ATOM_NAMES[b]", "less(view n.extra[a - ATOMS], view ATOM_NAMES[b])"), ("n.extra[a - ATOMS] < n.extra[b - ATOMS]", "less(view n.extra[a - ATOMS], view n.extra[b - ATOMS])"),
    ("    let Tree { dom, .. } = move t\n    dom\n", "    t.dom\n")]
AFTER = [("#), ..Default::default()}", "#)}")]
main()
