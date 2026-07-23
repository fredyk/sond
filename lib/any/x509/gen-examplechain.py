#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Generates lib/any/x509/examplechain_test.snd: certificate chains with the same shapes the
# public Web PKI presents over TLS (a cross-signed root as the last link, a four-certificate
# ECDSA chain that ends in an RSA anchor, an RSA-3072 leaf, a chain presented out of order, an
# expired self-signed certificate), built with fresh keys and reserved names only (example.org,
# example.com, example.net), so the test needs no network and names no real site.
#
# usage: python3 lib/any/x509/gen-examplechain.py > lib/any/x509/examplechain_test.snd
# Needs the `cryptography` package. Every run makes new keys, so the hex changes; the tests do not.
import datetime
import sys

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, rsa
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

UTC = datetime.timezone.utc
CA_FROM = datetime.datetime(2024, 1, 1, tzinfo=UTC)
CA_TO = datetime.datetime(2035, 1, 1, tzinfo=UTC)
LEAF_FROM = datetime.datetime(2026, 11, 1, tzinfo=UTC)
LEAF_TO = datetime.datetime(2027, 1, 30, tzinfo=UTC)
OLD_FROM = datetime.datetime(2020, 1, 1, tzinfo=UTC)
OLD_TO = datetime.datetime(2021, 1, 1, tzinfo=UTC)


def rsa_key(bits):
    return rsa.generate_private_key(public_exponent=65537, key_size=bits)


def ec_key(curve):
    return ec.generate_private_key(curve)


def name(cn, org="Example Trust Services"):
    return x509.Name([
        x509.NameAttribute(NameOID.COUNTRY_NAME, "US"),
        x509.NameAttribute(NameOID.ORGANIZATION_NAME, org),
        x509.NameAttribute(NameOID.COMMON_NAME, cn),
    ])


def ca_cert(subject, key, issuer_name, issuer_key, digest, path_len=None):
    b = (x509.CertificateBuilder()
         .subject_name(subject).issuer_name(issuer_name).public_key(key.public_key())
         .serial_number(x509.random_serial_number())
         .not_valid_before(CA_FROM).not_valid_after(CA_TO)
         .add_extension(x509.BasicConstraints(ca=True, path_length=path_len), critical=True)
         .add_extension(x509.KeyUsage(digital_signature=True, content_commitment=False,
                                      key_encipherment=False, data_encipherment=False,
                                      key_agreement=False, key_cert_sign=True, crl_sign=True,
                                      encipher_only=False, decipher_only=False), critical=True)
         .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False))
    return b.sign(issuer_key, digest)


def leaf_cert(hosts, key, issuer_name, issuer_key, digest, frm=LEAF_FROM, to=LEAF_TO, self_signed=False):
    rsa_leaf = isinstance(key, rsa.RSAPrivateKey)
    b = (x509.CertificateBuilder()
         .subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, hosts[0])]))
         .issuer_name(issuer_name).public_key(key.public_key())
         .serial_number(x509.random_serial_number())
         .not_valid_before(frm).not_valid_after(to)
         .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
         .add_extension(x509.KeyUsage(digital_signature=True, content_commitment=False,
                                      key_encipherment=rsa_leaf, data_encipherment=False,
                                      key_agreement=False, key_cert_sign=False, crl_sign=False,
                                      encipher_only=False, decipher_only=False), critical=True)
         .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH,
                                               ExtendedKeyUsageOID.CLIENT_AUTH]), critical=False)
         .add_extension(x509.SubjectAlternativeName([x509.DNSName(h) for h in hosts]), critical=False))
    return b.sign(key if self_signed else issuer_key, digest)


def der(c):
    return c.public_bytes(serialization.Encoding.DER)


def main():
    out = []
    sha256, sha384 = hashes.SHA256(), hashes.SHA384()

    # Anchors: the only certificates in the test's trust store.
    x1k = rsa_key(4096)
    x1n = name("Example Root X1")
    x1 = ca_cert(x1n, x1k, x1n, x1k, sha256)
    uk = rsa_key(4096)
    un = name("Example Root U", "Example Network Trust")
    u = ca_cert(un, uk, un, uk, sha384)

    # RSA hierarchy: leaf <- CA R1 <- Root RR (cross-signed by Root X1).
    rrk = rsa_key(4096)
    rrn = name("Example Root RR")
    rr_cross = ca_cert(rrn, rrk, x1n, x1k, sha256)
    r1k = rsa_key(2048)
    r1n = name("Example CA R1")
    r1 = ca_cert(r1n, r1k, rrn, rrk, sha256, 0)
    leaf_rsa = leaf_cert(["www.example.org", "example.org"], rsa_key(2048), r1n, r1k, sha256)
    leaf_rsa3072 = leaf_cert(["api.example.org"], rsa_key(3072), r1n, r1k, sha256)

    # ECDSA hierarchy, four certificates: leaf <- CA E1 <- Root RE (cross-signed by Root X2)
    # <- Root X2 (cross-signed by Root X1).
    x2k = ec_key(ec.SECP384R1())
    x2n = name("Example Root X2")
    x2_cross = ca_cert(x2n, x2k, x1n, x1k, sha256)
    rek = ec_key(ec.SECP384R1())
    ren = name("Example Root RE")
    re_cross = ca_cert(ren, rek, x2n, x2k, sha384)
    e1k = ec_key(ec.SECP384R1())
    e1n = name("Example CA E1")
    e1 = ca_cert(e1n, e1k, ren, rek, sha384, 0)
    leaf_ec = leaf_cert(["shop.example.com", "example.com"], ec_key(ec.SECP256R1()), e1n, e1k, sha384)
    leaf_ec384 = leaf_cert(["mail.example.net"], ec_key(ec.SECP384R1()), e1n, e1k, sha384)

    # Presented out of order: leaf <- CA R36 <- Root R46 (cross-signed by Root U).
    r46k = rsa_key(4096)
    r46n = name("Example Root R46", "Example Network Trust")
    r46_cross = ca_cert(r46n, r46k, un, uk, sha384)
    r36k = rsa_key(3072)
    r36n = name("Example CA R36", "Example Network Trust")
    r36 = ca_cert(r36n, r36k, r46n, r46k, sha384, 0)
    leaf_r36 = leaf_cert(["secure.example.com"], rsa_key(2048), r36n, r36k, sha256)

    # Expired and self-signed.
    oldk = rsa_key(2048)
    old = leaf_cert(["expired.example.org"], oldk, x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "expired.example.org")]),
                    oldk, sha256, OLD_FROM, OLD_TO, self_signed=True)

    certs = [
        ("ROOT_X1", "Example Root X1, self-signed RSA-4096: a trust anchor", x1),
        ("ROOT_U", "Example Root U, self-signed RSA-4096: a trust anchor", u),
        ("RSA_LEAF", "www.example.org, RSA-2048, issued by CA R1", leaf_rsa),
        ("RSA_CA_R1", "CA R1, RSA-2048, issued by Root RR", r1),
        ("RSA_ROOT_RR_CROSS", "Root RR cross-signed by Root X1", rr_cross),
        ("RSA3072_LEAF", "api.example.org, RSA-3072, issued by CA R1", leaf_rsa3072),
        ("EC_LEAF", "shop.example.com, ECDSA P-256, issued by CA E1", leaf_ec),
        ("EC384_LEAF", "mail.example.net, ECDSA P-384, issued by CA E1", leaf_ec384),
        ("EC_CA_E1", "CA E1, ECDSA P-384, issued by Root RE", e1),
        ("EC_ROOT_RE_CROSS", "Root RE (P-384) cross-signed by Root X2", re_cross),
        ("EC_ROOT_X2_CROSS", "Root X2 (P-384) cross-signed by Root X1 (RSA)", x2_cross),
        ("OOO_LEAF", "secure.example.com, RSA-2048, issued by CA R36", leaf_r36),
        ("OOO_ROOT_R46_CROSS", "Root R46 cross-signed by Root U", r46_cross),
        ("OOO_CA_R36", "CA R36, RSA-3072, issued by Root R46", r36),
        ("EXPIRED", "expired.example.org, self-signed, valid 2020 to 2021 only", old),
    ]
    w = out.append
    w("// SPDX-License-Identifier: Apache-2.0")
    w("// Copyright 2026 Jhon Magdalena Vila and the Sond contributors")
    w("//")
    w("// lib/any/x509/examplechain_test.snd: certificate chains with the shapes the public Web PKI")
    w("// presents over TLS, generated by lib/any/x509/gen-examplechain.py with fresh keys and")
    w("// reserved names only. Do not edit by hand: regenerate. The cases:")
    w("//   - RSA: leaf <- CA R1 <- Root RR, the last one cross-signed by the anchor Root X1")
    w("//   - ECDSA, four certificates: leaf <- CA E1 (P-384) <- Root RE (cross-signed by Root X2)")
    w("//       <- Root X2 (cross-signed by the RSA anchor Root X1)")
    w("//   - an RSA-3072 leaf under CA R1")
    w("//   - presented OUT OF ORDER: leaf, Root R46 cross-signed by the anchor Root U, CA R36")
    w("//   - an expired self-signed certificate, which must be REJECTED")
    w("// The trust store of every test holds only Root X1 and Root U; nothing touches the network.")
    w("")
    w('include "any/x509/chain.snd"')
    w('include "x86_64/linux/bytes.snd"')
    w('include "x86_64/linux/testing.snd"')
    w("")
    for ident, what, c in certs:
        d = der(c)
        w(f"// {what} ({len(d)} bytes)")
        w(f'let EX_{ident}: string = "{d.hex()}"')
    w("")
    for ident, _, _ in certs:
        w(f"let mut ex_{ident.lower()}: u8[16000]")
    w("let mut ex_host: u8[1024]")
    w("let mut ex_now: u8[128]")
    w(SUPPORT)
    w(TESTS)
    sys.stdout.write("\n".join(out).rstrip("\n") + "\n")


SUPPORT = '''
fn exhx(c: i64) -> i64 {
    if c >= 48 && c <= 57 { return c - 48 }
    if c >= 97 && c <= 102 { return c - 87 }
    c - 55
}
fn exload(hex: string, dst: u8[]) -> i64 {
    let h = bytes_from_str(hex)
    let n = bytes_len(h) / 2
    for i in 0..n {
        if i < dst.len { dst[i] = (exhx(bytes_get(h, 2 * i)) << 4) | exhx(bytes_get(h, 2 * i + 1)) }
    }
    n
}
fn exseth(text: string) -> i64 {
    let t = bytes_from_str(text)
    for i in 0..bytes_len(t) { if i < 1024 { ex_host[i] = bytes_get(t, i) } }
    bytes_len(t)
}
fn exsetnow(text: string) -> i64 {
    let t = bytes_from_str(text)
    for i in 0..bytes_len(t) { if i < 128 { ex_now[i] = bytes_get(t, i) } }
    bytes_len(t)
}
// The test's trust store: Root X1 and Root U, nothing else.
fn exroots(store: DerList) -> i64 {
    let a = exload(EX_ROOT_X1, ex_root_x1)
    x509_list_add(store, ex_root_x1, a)
    let b = exload(EX_ROOT_U, ex_root_u)
    x509_list_add(store, ex_root_u, b)
    2
}
'''

TESTS = '''
test "x509 example chain: an RSA chain whose last link is a cross-signed root anchors" {
    let chain = x509_list_new()
    x509_list_set(chain, 0, ex_rsa_leaf, exload(EX_RSA_LEAF, ex_rsa_leaf))
    x509_list_set(chain, 1, ex_rsa_ca_r1, exload(EX_RSA_CA_R1, ex_rsa_ca_r1))
    x509_list_set(chain, 2, ex_rsa_root_rr_cross, exload(EX_RSA_ROOT_RR_CROSS, ex_rsa_root_rr_cross))
    let roots = x509_list_new()
    let nr = exroots(roots)
    let h: string = "www.example.org"
    let t: string = "20261209000000"
    exsetnow(t)
    assert_eq(x509_verify_chain(chain, 3, roots, nr, ex_host, exseth(h), ex_now), 1)
}

test "x509 example chain: a four-certificate ECDSA P-384 chain anchors at an RSA root" {
    let chain = x509_list_new()
    x509_list_set(chain, 0, ex_ec_leaf, exload(EX_EC_LEAF, ex_ec_leaf))
    x509_list_set(chain, 1, ex_ec_ca_e1, exload(EX_EC_CA_E1, ex_ec_ca_e1))
    x509_list_set(chain, 2, ex_ec_root_re_cross, exload(EX_EC_ROOT_RE_CROSS, ex_ec_root_re_cross))
    x509_list_set(chain, 3, ex_ec_root_x2_cross, exload(EX_EC_ROOT_X2_CROSS, ex_ec_root_x2_cross))
    let roots = x509_list_new()
    let nr = exroots(roots)
    let h: string = "shop.example.com"
    let t: string = "20261209000000"
    exsetnow(t)
    assert_eq(x509_verify_chain(chain, 4, roots, nr, ex_host, exseth(h), ex_now), 1)
}

test "x509 example chain: a P-384 leaf under the same ECDSA chain also anchors" {
    let chain = x509_list_new()
    x509_list_set(chain, 0, ex_ec384_leaf, exload(EX_EC384_LEAF, ex_ec384_leaf))
    x509_list_set(chain, 1, ex_ec_ca_e1, exload(EX_EC_CA_E1, ex_ec_ca_e1))
    x509_list_set(chain, 2, ex_ec_root_re_cross, exload(EX_EC_ROOT_RE_CROSS, ex_ec_root_re_cross))
    x509_list_set(chain, 3, ex_ec_root_x2_cross, exload(EX_EC_ROOT_X2_CROSS, ex_ec_root_x2_cross))
    let roots = x509_list_new()
    let nr = exroots(roots)
    let h: string = "mail.example.net"
    let t: string = "20261209000000"
    exsetnow(t)
    assert_eq(x509_verify_chain(chain, 4, roots, nr, ex_host, exseth(h), ex_now), 1)
}

test "x509 example chain: an RSA-3072 leaf anchors" {
    let chain = x509_list_new()
    x509_list_set(chain, 0, ex_rsa3072_leaf, exload(EX_RSA3072_LEAF, ex_rsa3072_leaf))
    x509_list_set(chain, 1, ex_rsa_ca_r1, exload(EX_RSA_CA_R1, ex_rsa_ca_r1))
    x509_list_set(chain, 2, ex_rsa_root_rr_cross, exload(EX_RSA_ROOT_RR_CROSS, ex_rsa_root_rr_cross))
    let roots = x509_list_new()
    let nr = exroots(roots)
    let h: string = "api.example.org"
    let t: string = "20261209000000"
    exsetnow(t)
    assert_eq(x509_verify_chain(chain, 3, roots, nr, ex_host, exseth(h), ex_now), 1)
}

test "x509 example chain: a chain presented out of order still anchors" {
    let chain = x509_list_new()
    x509_list_set(chain, 0, ex_ooo_leaf, exload(EX_OOO_LEAF, ex_ooo_leaf))
    x509_list_set(chain, 1, ex_ooo_root_r46_cross, exload(EX_OOO_ROOT_R46_CROSS, ex_ooo_root_r46_cross))
    x509_list_set(chain, 2, ex_ooo_ca_r36, exload(EX_OOO_CA_R36, ex_ooo_ca_r36))
    let roots = x509_list_new()
    let nr = exroots(roots)
    let h: string = "secure.example.com"
    let t: string = "20261209000000"
    exsetnow(t)
    assert_eq(x509_verify_chain(chain, 3, roots, nr, ex_host, exseth(h), ex_now), 1)
}

test "x509 example chain: an expired self-signed certificate is rejected" {
    let chain = x509_list_new()
    x509_list_set(chain, 0, ex_expired, exload(EX_EXPIRED, ex_expired))
    let roots = x509_list_new()
    let nr = exroots(roots)
    let h: string = "expired.example.org"
    let t: string = "20261209000000"
    exsetnow(t)
    assert_eq(x509_verify_chain(chain, 1, roots, nr, ex_host, exseth(h), ex_now), 0)
}

test "x509 example chain: the right chain for another host name is rejected" {
    let chain = x509_list_new()
    x509_list_set(chain, 0, ex_rsa_leaf, exload(EX_RSA_LEAF, ex_rsa_leaf))
    x509_list_set(chain, 1, ex_rsa_ca_r1, exload(EX_RSA_CA_R1, ex_rsa_ca_r1))
    x509_list_set(chain, 2, ex_rsa_root_rr_cross, exload(EX_RSA_ROOT_RR_CROSS, ex_rsa_root_rr_cross))
    let roots = x509_list_new()
    let nr = exroots(roots)
    let h: string = "www.example.com"
    let t: string = "20261209000000"
    exsetnow(t)
    assert_eq(x509_verify_chain(chain, 3, roots, nr, ex_host, exseth(h), ex_now), 0)
}

test "x509 example chain: a one-byte change in the leaf issuer keeps the chain rejected" {
    let chain = x509_list_new()
    x509_list_set(chain, 1, ex_rsa_ca_r1, exload(EX_RSA_CA_R1, ex_rsa_ca_r1))
    x509_list_set(chain, 2, ex_rsa_root_rr_cross, exload(EX_RSA_ROOT_RR_CROSS, ex_rsa_root_rr_cross))
    let roots = x509_list_new()
    let nr = exroots(roots)
    let h: string = "www.example.org"
    let t: string = "20261209000000"
    exsetnow(t)
    let n = exload(EX_RSA_LEAF, ex_rsa_leaf)
    let iss: i64[2]
    x509_tbs_issuer(ex_rsa_leaf, 0, iss)
    let last = iss[0] + iss[1] - 1
    if last >= 0 && last < 16000 { ex_rsa_leaf[last] = ex_rsa_leaf[last] ^ 1 }
    x509_list_set(chain, 0, ex_rsa_leaf, n)
    assert_eq(x509_verify_chain(chain, 3, roots, nr, ex_host, exseth(h), ex_now), 0)
}

test "x509 example chain: without the anchor in the store nothing verifies" {
    let chain = x509_list_new()
    x509_list_set(chain, 0, ex_rsa_leaf, exload(EX_RSA_LEAF, ex_rsa_leaf))
    x509_list_set(chain, 1, ex_rsa_ca_r1, exload(EX_RSA_CA_R1, ex_rsa_ca_r1))
    x509_list_set(chain, 2, ex_rsa_root_rr_cross, exload(EX_RSA_ROOT_RR_CROSS, ex_rsa_root_rr_cross))
    let roots = x509_list_new()
    let b = exload(EX_ROOT_U, ex_root_u)
    x509_list_add(roots, ex_root_u, b)
    let h: string = "www.example.org"
    let t: string = "20261209000000"
    exsetnow(t)
    assert_eq(x509_verify_chain(chain, 3, roots, 1, ex_host, exseth(h), ex_now), 0)
}
'''

if __name__ == "__main__":
    main()
