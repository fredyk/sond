# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
"""Mechanical rewriter: Sond raw memory access to typed pointers.

Rewrites `peekW(E)` / `pokeW(E, v)` into indexing when the rewrite is exact, and annotates
legacy parameters (`p: []`, and `p: i64` used as an address) with the pointer type their single
access width dictates. Everything it cannot prove exact is left in place and listed as residue.

Run from the repository root:  python3 tools/migrate/migrate.py [--check]
"""

import argparse
import os
import re
import sys
from collections import namedtuple

Residue = namedtuple("Residue", "line kind reason")

INT_BITS = {"i8": 8, "u8": 8, "i16": 16, "u16": 16, "i32": 32, "u32": 32, "i64": 64, "u64": 64}
SLICE_FOR_BITS = {8: "u8[]", 16: "u16[]", 32: "u32[]", 64: "i64[]"}
ACCESS_RE = re.compile(r"(?<![\w.])(peek|poke)(\w*)\s*\(")
FN_RE = re.compile(r"(?<![\w.])fn\s+(\w+)\s*\(")
LET_ARRAY_RE = re.compile(r"(?<![\w.])let\s+(?:mut\s+)?(\w+)\s*\[\s*([^\]]*?)\s*\]")
LET_RE = re.compile(
    r"(?<![\w.])let\s+(?:mut\s+)?(\w+)\s*(?::\s*(\*?)\s*(\w+)\s*(?:\[\s*([^\]]*?)\s*\])?)?\s*[=;\n]"
)
VIEW_TYPE_RE = re.compile(r"^(\w+)\s*\[\s*([^\]]*?)\s*\]$")
IDENT_RE = re.compile(r"^\w+$")
INT_LIT_RE = re.compile(r"^\d+$")
TEST_RE = re.compile(r"(?<![\w.])test\s")
PLAIN_EXPR_RE = re.compile(r"^[\w.]+$")

LENGTH_REASON = (
    "slice without a length: indexing is refused until the caller passes one "
    "(ptr_from_int(addr, len))"
)


def mask(text):
    """Blank out `//` comments and string/char literal bodies, keeping every offset and newline."""
    out = list(text)
    n = len(text)
    i = 0

    def blank(a, b):
        for k in range(a, b):
            if out[k] not in "\r\n":
                out[k] = " "

    while i < n:
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
        elif text[i] in "\"'":
            quote = text[i]
            j = i + 1
            while j < n and text[j] != quote:
                j += 2 if text[j] == "\\" else 1
            j = min(j + 1, n)
            blank(i, j)
            i = j
        else:
            i += 1
    return "".join(out)


def close_of(masked, open_at):
    depth = 0
    for j in range(open_at, len(masked)):
        c = masked[j]
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
            if depth == 0:
                return j
    raise ValueError("unbalanced bracket at offset %d" % open_at)


def split_top(masked, start, end, sep):
    """Spans (start, end) of the parts of masked[start:end] split at depth-0 `sep`."""
    parts, depth, cut = [], 0, start
    for j in range(start, end):
        c = masked[j]
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
        elif c == sep and depth == 0:
            parts.append((cut, j))
            cut = j + 1
    parts.append((cut, end))
    return parts


def line_of(masked, offset):
    return masked.count("\n", 0, offset) + 1


def trimmed(text, span):
    s, e = span
    while s < e and text[s].isspace():
        s += 1
    while e > s and text[e - 1].isspace():
        e -= 1
    return s, e


def classify_type(text):
    """(kind, a, b): legacy | ptr(pointee) | view(elem, len) | other(text)."""
    t = text.strip()
    if t == "[]":
        return ("legacy", None, None)
    if t.startswith("*"):
        return ("ptr", t[1:].strip(), None)
    m = VIEW_TYPE_RE.match(t)
    if m:
        return ("view", m.group(1), m.group(2))
    return ("other", t, None)


def wrap(expr):
    if PLAIN_EXPR_RE.match(expr):
        return expr
    if expr.startswith("(") and close_of("(" + expr + ")", 0) == len(expr) + 1:
        return expr
    return "(" + expr + ")"


def parse_address(text, masked, span):
    """(base, const_bytes, [(coef_bytes, expr_text)]) or None when not `name [+ term]*`."""
    parts = split_top(masked, span[0], span[1], "+")
    base_span = trimmed(text, parts[0])
    if not IDENT_RE.match(text[base_span[0]:base_span[1]]):
        return None
    base = text[base_span[0]:base_span[1]]
    const, terms = 0, []
    for part in parts[1:]:
        s, e = trimmed(text, part)
        body = text[s:e]
        if INT_LIT_RE.match(body):
            const += int(body)
            continue
        stars = split_top(masked, s, e, "*")
        if len(stars) == 2:
            a, b = trimmed(text, stars[0]), trimmed(text, stars[1])
            sa, sb = text[a[0]:a[1]], text[b[0]:b[1]]
            if INT_LIT_RE.match(sa) and INT_LIT_RE.match(sb):
                const += int(sa) * int(sb)
                continue
            if INT_LIT_RE.match(sa) and not INT_LIT_RE.match(sb):
                terms.append((int(sa), sb))
                continue
            if INT_LIT_RE.match(sb) and not INT_LIT_RE.match(sa):
                terms.append((int(sb), sa))
                continue
        terms.append((1, body))
    return base, const, terms


def index_text(const, terms, width_bytes):
    """The element index for an access of `width_bytes`, or None when it is not exact."""
    if const % width_bytes:
        return None
    pieces = []
    for coef, expr in terms:
        if coef % width_bytes:
            return None
        k = coef // width_bytes
        pieces.append(wrap(expr) if k == 1 else "%s * %d" % (wrap(expr), k))
    if const // width_bytes or not pieces:
        pieces.append(str(const // width_bytes))
    return " + ".join(pieces)


def body_open(masked, start):
    """Offset of the `{` that opens the body after a signature, or None for a bodiless `fn`.

    Skips the header clauses that carry their own braces and brackets: `ensures { ... }`,
    `requires { ... }`, `effects [...]`, and the return type's `( r: T )`.
    """
    i = start
    while i < len(masked):
        c = masked[i]
        if c == "{":
            return i
        if c == ";":
            return None
        if c in "([":
            i = close_of(masked, i) + 1
            continue
        m = re.match(r"(ensures|requires)\b", masked[i:i + 10])
        if m:
            i = masked.index("{", i)
            i = close_of(masked, i) + 1
            continue
        i += 1
    return None


def function_bodies(masked):
    """Yield (name, params_span, body_span) for every function and test block with a body.

    A test block has no parameters: its span is (None, None) and it gets no parameter rules.
    """
    for m in FN_RE.finditer(masked):
        open_p = m.end() - 1
        close_p = close_of(masked, open_p)
        open_b = body_open(masked, close_p + 1)
        if open_b is None:
            continue
        yield m.group(1), (open_p + 1, close_p), (open_b + 1, close_of(masked, open_b))
    for m in TEST_RE.finditer(masked):
        open_b = body_open(masked, m.end())
        if open_b is None:
            continue
        yield "test", (None, None), (open_b + 1, close_of(masked, open_b))


def declared_kinds(text, masked, matches, lo, hi):
    """Kinds of the `let` declarations whose position is in [lo, hi)."""
    kinds = {}
    for m in matches:
        if not lo <= m[0] < hi:
            continue
        _, name, info = m
        kinds[name] = info
    return kinds


def let_declarations(masked):
    """(offset, name, kind-info) for every `let` in the file, typed or not."""
    found = []
    for m in LET_RE.finditer(masked):
        name = m.group(1)
        if m.group(3) is None:
            info = ("unknown", None, None)
        elif m.group(2) == "*":
            info = ("ptr", m.group(3), None)
        elif m.group(4) is not None:
            info = ("view", m.group(3), m.group(4))
        else:
            info = ("other", m.group(3), None)
        found.append((m.start(), name, info))
    for m in LET_ARRAY_RE.finditer(masked):
        # `let name[N]` is a fixed array of N words (8 bytes each).
        found.append((m.start(), m.group(1), ("view", "i64", m.group(2))))
    return found


def param_kinds(text, masked, ps, pe):
    kinds = {}
    for part in split_top(masked, ps, pe, ","):
        s, e = trimmed(text, part)
        if s == e:
            continue
        colon = masked.find(":", s, e)
        if colon < 0:
            continue
        pname = text[s:colon].strip()
        ts, te = trimmed(text, (colon + 1, e))
        kinds[pname] = (classify_type(text[ts:te]), (ts, te))
    return kinds


def migrate_source(text, annotate=True):
    """Return (new_text, residue) for one Sond source file, run to a fixed point.

    One pass can unlock another (a write whose value held a read folds only after the read did),
    so the rules are applied until nothing changes; a second run of the tool then changes nothing.

    `annotate=False` leaves every parameter's type alone (the slice annotations need the compiler
    that accepts raw access through a length-less slice) and reports them instead.
    """
    while True:
        new, residue = _migrate_once(text, annotate)
        if new == text:
            return new, residue
        text = new


def _migrate_once(text, annotate):
    masked = mask(text)
    bodies = list(function_bodies(masked))
    lets = let_declarations(masked)
    body_spans = [(bs, be) for _, _, (bs, be) in bodies]
    global_lets = [
        (off, name, info) for off, name, info in lets
        if not any(bs <= off < be for bs, be in body_spans)
    ]
    edits = []          # (start, end, replacement) on the original text
    handled = set()     # offsets of accesses that were rewritten
    reasons = {}        # offset of an access that stayed -> reason
    extra = []          # (offset, kind, reason) for parameters, not accesses

    for name, (ps, pe), (bs, be) in bodies:
        kinds = {n: (info, None) for _, n, info in global_lets}
        kinds.update({n: (info, None) for n, info in
                      ((n, i) for _, n, i in lets if bs <= _ < be)})
        if ps is not None:
            kinds.update(param_kinds(text, masked, ps, pe))

        sites = []
        for m in ACCESS_RE.finditer(masked, bs, be):
            open_at = m.end() - 1
            close_at = close_of(masked, open_at)
            args = split_top(masked, open_at + 1, close_at, ",")
            sites.append((m.start(), m.group(1), m.group(2), open_at, close_at, args))

        # Widths each name is read or written with, for legacy parameters.
        widths, unclean = {}, set()
        for start, op, suffix, open_at, close_at, args in sites:
            if not args or args[0][1] <= args[0][0]:
                continue
            addr = parse_address(text, masked, trimmed(text, args[0]))
            if addr is None:
                continue
            if suffix in ("8", "16", "32", "64"):
                widths.setdefault(addr[0], set()).add(int(suffix))
            else:
                unclean.add(addr[0])

        decided = {}
        for pname, ((kind, a, _), tspan) in kinds.items():
            if tspan is None:
                continue
            if kind == "ptr" and a in INT_BITS:
                # `*u8` is a compile error now: a primitive pointer is the slice `u8[]`.
                if annotate:
                    edits.append((tspan[0], tspan[1], "%s[]" % a))
                else:
                    extra.append((tspan[0], "param", "primitive pointer waits for the slice annotation"))
                continue
            if kind != "legacy" and not (kind == "other" and a == "i64"):
                continue
            used = widths.get(pname, set())
            if kind != "legacy" and not used and pname not in unclean:
                continue  # an integer that is never read raw is just an integer
            if pname in unclean or len(used) != 1:
                if used or pname in unclean:
                    extra.append((tspan[0], "param", "widths mixed or not raw: a human decides"))
                else:
                    extra.append((tspan[0], "param", "width not deducible: no raw access in the body"))
                continue
            width = next(iter(used))
            decided[pname] = width
            if annotate:
                edits.append((tspan[0], tspan[1], SLICE_FOR_BITS[width]))
            else:
                extra.append((tspan[0], "param", "slice annotation waits for the ptr-slices compiler"))

        for start, op, suffix, open_at, close_at, args in sites:
            if suffix not in ("8", "16", "32", "64"):
                if suffix in ("f32", "f64"):
                    reasons[start] = "float access: SSE register class, no typed form yet"
                elif suffix == "":
                    reasons[start] = "not a sized accessor, no typed form yet"
                else:
                    reasons[start] = "endian or char form, no typed form yet"
                continue
            bits = int(suffix)
            wb = bits // 8
            if (op == "peek" and len(args) != 1) or (op == "poke" and len(args) != 2):
                reasons[start] = "unexpected argument count"
                continue
            if any(ACCESS_RE.search(masked, s, e) for s, e in args):
                reasons[start] = "nested raw access inside the address or the value"
                continue
            addr = parse_address(text, masked, trimmed(text, args[0]))
            if addr is None:
                reasons[start] = "address expression is not a name plus offsets"
                continue
            base, const, terms = addr
            kind, a, b = kinds.get(base, (("unknown", None, None), None))[0]
            if base in decided:
                reasons[start] = LENGTH_REASON
                continue
            elif kind == "view":
                if not b:
                    reasons[start] = "slice without a declared length: indexing is refused"
                    continue
                if INT_BITS.get(a) != bits:
                    reasons[start] = "view element is %s bits, the access is %d bits" % (
                        INT_BITS.get(a, "not an integer"), bits)
                    continue
            elif kind == "ptr":
                reasons[start] = LENGTH_REASON if a in INT_BITS else "pointer to a struct: no raw fold yet"
                continue
            elif kind == "legacy":
                reasons[start] = "widths mixed or not raw: a human decides"
                continue
            else:
                reasons[start] = "base is a local or global of unknown type: a human decides"
                continue
            idx = index_text(const, terms, wb)
            if idx is None:
                reasons[start] = "offset is not a multiple of the access width"
                continue
            if op == "peek":
                edits.append((start, close_at + 1, "%s[%s]" % (base, idx)))
            else:
                if not is_statement(text, masked, start):
                    reasons[start] = "poke in expression position: no typed assignment form"
                    continue
                vs, ve = trimmed(text, args[1])
                edits.append((start, close_at + 1, "%s[%s] = %s" % (base, idx, text[vs:ve])))
            handled.add(start)

    residue = []
    for m in ACCESS_RE.finditer(masked):
        if m.start() in handled:
            continue
        reason = reasons.get(m.start(), "outside any function: no typed form, a human decides")
        residue.append(Residue(line_of(masked, m.start()), "access", reason))
    for offset, kind, reason in extra:
        residue.append(Residue(line_of(masked, offset), kind, reason))
    residue.sort(key=lambda r: (r.line, r.kind))

    out = text
    for start, end, new in sorted(edits, reverse=True):
        out = out[:start] + new + out[end:]
    return out, residue


def is_statement(text, masked, start):
    j = start - 1
    while j >= 0 and masked[j].isspace():
        j -= 1
    if j < 0 or masked[j] in ";{}":
        return True
    first_on_line = masked.rfind("\n", 0, start) < 0 or masked[masked.rfind("\n", 0, start) + 1:start].strip() == ""
    return first_on_line and (masked[j].isalnum() or masked[j] in ")]\"'_")


def migrate_file(path, write, annotate=True):
    with open(path, "r", encoding="utf-8", newline="") as f:
        text = f.read()
    new, residue = migrate_source(text, annotate)
    if write and new != text:
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(new)
    return new != text, residue


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", default=os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..")))
    parser.add_argument("--residue", default=None, help="residue report path (default tools/migrate/residue.md)")
    parser.add_argument("--check", action="store_true", help="report without writing anything")
    parser.add_argument("--annotate", action="store_true",
                        help="also retype parameters as slices (needs the ptr-slices compiler)")
    args = parser.parse_args(argv)
    report_path = args.residue or os.path.join(args.root, "tools", "migrate", "residue.md")
    by_tree = {}
    changed = 0
    for top in ("lib", "examples", "tests"):
        for dirpath, dirnames, filenames in os.walk(os.path.join(args.root, top)):
            dirnames.sort()
            for fn in sorted(filenames):
                if not fn.endswith(".snd"):
                    continue
                path = os.path.join(dirpath, fn)
                rel = os.path.relpath(path, args.root)
                did, residue = migrate_file(path, not args.check, args.annotate)
                changed += did
                for r in residue:
                    group = "/".join(rel.split(os.sep)[:2]) if top == "lib" else top
                    by_tree.setdefault(group, []).append((rel, r))
    lines = ["# Residue of the pointer migration", "",
             "Every `peek*`/`poke*` (and every `p: []` / `p: i64` parameter) the rewriter did not",
             "migrate, by subtree, with its reason. Generated by `tools/migrate/migrate.py`.", ""]
    total = 0
    for group in sorted(by_tree):
        entries = by_tree[group]
        total += len(entries)
        lines += ["## %s (%d)" % (group, len(entries)), ""]
        for rel, r in entries:
            lines.append("- `%s:%d` (%s): %s" % (rel, r.line, r.kind, r.reason))
        lines.append("")
    lines.insert(4, "Total residue: %d. Files rewritten: %d." % (total, changed))
    lines.insert(5, "")
    if not args.check:
        with open(report_path, "w", encoding="utf-8") as f:
            f.write("\n".join(lines))
    print("files changed: %d, residue entries: %d" % (changed, total))
    return 0


if __name__ == "__main__":
    sys.exit(main())
