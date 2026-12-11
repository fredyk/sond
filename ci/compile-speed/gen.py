# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
import sys
n, run = int(sys.argv[1]), int(sys.argv[2])
for lang in ("snd", "rs"):
    out = []
    for i in range(n):
        body = f"let mut s = x + {run}\n    let mut i = 0\n    {'for' if lang=='snd' else 'while'} i < 10 {{\n        s = s + i * {i+1}{'' if lang=='snd' else ';'}\n        i = i + 1{'' if lang=='snd' else ';'}\n    }}\n    s"
        if lang == "rs": body = body.replace(f"let mut s = x + {run}\n", f"let mut s = x + {run};\n").replace("let mut i = 0\n", "let mut i = 0;\n")
        out.append(f"fn f{i}(x: i64) -> i64 {{\n    {body}\n}}\n")
    calls = "".join(f"    t = f{i}(t){'' if lang=='snd' else ';'}\n" for i in range(n))
    semi = '' if lang=='snd' else ';'
    ret = "t % 100" if lang=="snd" else "std::process::exit((t % 100) as i32);"
    head = "fn main() -> i64 {" if lang=="snd" else "fn main() {"
    out.append(f"{head}\n    let mut t = {run}{semi}\n{calls}    {ret}\n}}\n")
    open(f"p{n}_{run}.{lang}", "w").write("".join(out))
