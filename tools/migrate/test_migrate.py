# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
import unittest

from migrate import migrate_source


def rewrite(src):
    return migrate_source(src)[0]


def residue_lines(src):
    return [r.line for r in migrate_source(src)[1]]


class LegacyParamTests(unittest.TestCase):
    def test_param_becomes_a_slice_and_its_raw_accesses_stay_residue(self):
        # a slice has no length here, so indexing it is refused: the access stays raw
        src = (
            "fn f(p: []) -> i64 {\n"
            "    let a = peek64(p + 8 * 2)\n"
            "    poke64(p, 5)\n"
            "    return a\n"
            "}\n"
        )
        out, residue = migrate_source(src)
        self.assertEqual(out, src.replace("p: []", "p: i64[]"))
        self.assertEqual([r.line for r in residue], [2, 3])
        self.assertIn("length", residue[0].reason)

    def test_byte_param_becomes_u8_slice(self):
        src = "fn f(p: []) {\n    poke8(p + 1, 7)\n}\n"
        out, residue = migrate_source(src)
        self.assertEqual(out, src.replace("p: []", "p: u8[]"))
        self.assertEqual([r.line for r in residue], [2])

    def test_mixed_widths_are_not_guessed(self):
        src = (
            "fn f(p: []) -> i64 {\n"
            "    return peek8(p) + peek64(p)\n"
            "}\n"
        )
        out, residue = migrate_source(src)
        self.assertEqual(out, src.replace("p: []", "p: []"))
        self.assertEqual(sorted(r.line for r in residue), [1, 2, 2])

    def test_param_with_no_raw_access_stays_residue(self):
        src = "fn f(p: []) -> i64 {\n    return g(p)\n}\n"
        out, residue = migrate_source(src)
        self.assertEqual(out, src)
        self.assertEqual([r.line for r in residue], [1])

    def test_unaligned_word_offset_stays_raw(self):
        src = "fn f(p: []) -> i64 {\n    return peek64(p + 4)\n}\n"
        out, residue = migrate_source(src)
        self.assertEqual(out, "fn f(p: i64[]) -> i64 {\n    return peek64(p + 4)\n}\n")
        self.assertEqual([r.line for r in residue], [2])

    def test_scaled_index_expression_is_kept_raw_with_its_slice(self):
        src = "fn f(p: []) -> i64 {\n    return peek64(p + 8 * (i + 1))\n}\n"
        self.assertEqual(
            rewrite(src),
            "fn f(p: i64[]) -> i64 {\n    return peek64(p + 8 * (i + 1))\n}\n",
        )

    def test_integer_param_used_as_address_becomes_slice(self):
        src = "fn g(addr: i64) {\n    poke64(addr, 0)\n}\n"
        self.assertEqual(rewrite(src), "fn g(addr: i64[]) {\n    poke64(addr, 0)\n}\n")

    def test_integer_param_never_read_raw_is_left_alone(self):
        src = "fn g(n: i64) -> i64 {\n    return n + 1\n}\n"
        out, residue = migrate_source(src)
        self.assertEqual(out, src)
        self.assertEqual(residue, [])

    def test_annotate_off_keeps_parameter_types_and_reports_them(self):
        src = "fn f(p: []) -> i64 {\n    return peek64(p)\n}\n"
        out, residue = migrate_source(src, annotate=False)
        self.assertEqual(out, src)
        self.assertIn(1, [r.line for r in residue])

    def test_primitive_pointer_becomes_slice(self):
        src = "fn f(p: *u32) -> i64 {\n    return 0\n}\n"
        self.assertEqual(rewrite(src), "fn f(p: u32[]) -> i64 {\n    return 0\n}\n")

    def test_struct_pointer_stays_a_pointer(self):
        src = "fn f(s: *Point) -> i64 {\n    return s.x\n}\n"
        out, residue = migrate_source(src)
        self.assertEqual(out, src)
        self.assertEqual(residue, [])


class DeclaredViewTests(unittest.TestCase):
    def test_byte_view_accesses_fold_to_indexing(self):
        src = (
            "fn f(off: i64) -> i64 {\n"
            "    let mut buf: u8[16]\n"
            "    poke8(buf + off, 9)\n"
            "    return peek8(buf + 3)\n"
            "}\n"
        )
        self.assertEqual(
            rewrite(src),
            "fn f(off: i64) -> i64 {\n    let mut buf: u8[16]\n"
            "    buf[off] = 9\n    return buf[3]\n}\n",
        )

    def test_view_width_mismatch_is_not_folded(self):
        src = "fn f() -> i64 {\n    let mut buf: u8[16]\n    return peek64(buf)\n}\n"
        out, residue = migrate_source(src)
        self.assertEqual(out, src)
        self.assertEqual([r.line for r in residue], [3])


class SafetyTests(unittest.TestCase):
    def test_comments_and_string_literals_are_not_rewritten(self):
        src = (
            "fn f(p: []) -> i64 {\n"
            "    // peek64(p) is the old form\n"
            "    let s = \"poke64(p, 1)\"\n"
            "    return peek64(p)\n"
            "}\n"
        )
        out = rewrite(src)
        self.assertIn("// peek64(p) is the old form", out)
        self.assertIn('"poke64(p, 1)"', out)
        self.assertIn("return peek64(p)", out)

    def test_asm_blocks_are_not_rewritten(self):
        src = (
            "fn f(p: i64) {\n"
            "    asm(\"peek64 p\")\n"
            "    poke64(p, 1)\n"
            "}\n"
        )
        self.assertIn('asm("peek64 p")', rewrite(src))
        self.assertIn("poke64(p, 1)", rewrite(src))

    def test_poke_in_expression_position_is_residue(self):
        src = "fn f(p: []) -> i64 {\n    let r = poke64(p, 1)\n    return 0\n}\n"
        out, residue = migrate_source(src)
        self.assertIn("let r = poke64(p, 1)", out)
        self.assertEqual([r.line for r in residue], [2])

    def test_integer_local_as_base_is_residue(self):
        src = "fn f() -> i64 {\n    let q = heap()\n    return peek64(q)\n}\n"
        out, residue = migrate_source(src)
        self.assertEqual(out, src)
        self.assertEqual([r.line for r in residue], [3])

    def test_float_access_is_residue(self):
        src = "fn f(p: *i64) -> f64 {\n    return peekf64(p)\n}\n"
        out, residue = migrate_source(src)
        self.assertEqual(out, src.replace("*i64", "i64[]"))
        self.assertEqual([r.line for r in residue], [2])

    def test_existing_primitive_pointer_param_is_a_slice_with_residue(self):
        src = "fn f(p: *u8) -> i64 {\n    return peek8(p + 1)\n}\n"
        out, residue = migrate_source(src)
        self.assertEqual(out, src.replace("*u8", "u8[]"))
        self.assertEqual([r.line for r in residue], [2])

    def test_never_introduces_the_integer_bridge(self):
        src = "fn f(p: []) -> i64 {\n    return peek64(p) + peek8(p + 1)\n}\n"
        self.assertNotIn("ptr_from_int", rewrite(src))

    def test_idempotent(self):
        src = (
            "fn f(p: []) -> i64 {\n    poke64(p + 8, 3)\n    return peek64(p)\n}\n"
            "fn g(buf: u8[8]) -> i64 {\n    poke8(buf + 1, 2)\n    return peek32(buf)\n}\n"
        )
        once = rewrite(src)
        self.assertEqual(rewrite(once), once)

    def test_nested_access_in_a_value_is_folded_in_one_pass(self):
        # the inner read folds first; the outer write must then fold too, in the same pass
        src = (
            "fn f() -> i64 {\n"
            "    let ws[4]\n"
            "    let st[4]\n"
            "    poke64(ws + 8, peek64(st + 8))\n"
            "    return 0\n"
            "}\n"
        )
        once = rewrite(src)
        self.assertIn("ws[1] = st[1]", once)
        self.assertEqual(rewrite(once), once)

    def test_crlf_and_indentation_are_preserved(self):
        src = "fn f(p: []) -> i64 {\r\n\t\treturn peek64(p + 16)\r\n}\r\n"
        self.assertEqual(rewrite(src), "fn f(p: i64[]) -> i64 {\r\n\t\treturn peek64(p + 16)\r\n}\r\n")


if __name__ == "__main__":
    unittest.main()
