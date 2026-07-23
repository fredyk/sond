#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Jhon Magdalena Vila and the Sond contributors
#
# Generates the certificate fixtures that the x509 and tls tests embed as hex, with fresh keys
# and reserved names only (example.com, example.org, example.net), so no test names a real
# site or carries a real site's certificate. Two hierarchies, in the shapes the public Web PKI
# serves over TLS:
#
#   ECDSA: leaf (P-256, ecdsa-with-SHA256) <- CA P256 (P-256, signed ecdsa-with-SHA384)
#          <- Root P384 (P-384, self-signed), plus Root P384 CROSS-SIGNED by the RSA-2048
#          Root RSA (same subject and key, sha256WithRSAEncryption).
#          The leaf's SAN list mixes exact and wildcard names: example.com, www.example.com,
#          *.api.example.com. It is valid 2026-07-01 00:00:00 to 2026-09-29 00:00:00 UTC, both
#          as UTCTime.
#   RSA:   an RSA-3072 leaf (sha256WithRSA) and an RSA-3072 leaf signed with sha512WithRSA,
#          both under an RSA-4096 CA signed (sha384WithRSA) by Root RSA; and an RSA-2048 leaf
#          under an RSA-3072 CA. And an RSA-4096 pair for the older digests: an RSA-4096 CA
#          signed with sha512WithRSA by an RSA-4096 root that signs itself with sha1WithRSA.
#
# usage: python3 lib/any/x509/gen-testchain.py
# Prints one `let NAME: string = "..."` line per certificate, with a comment saying what it
# is; each test file embeds the constants it uses under the same names. Needs the
# `cryptography` package. Every run makes new keys, so the hex changes and the DER lengths of
# the ECDSA certificates move by a byte or two (realcert_test.snd asserts the leaf's length);
# what the tests check does not change.
import datetime
import sys

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, padding, rsa
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

UTC = datetime.timezone.utc


def at(y, mo, d, h=0, mi=0, s=0):
    return datetime.datetime(y, mo, d, h, mi, s, tzinfo=UTC)


ROOT_FROM, ROOT_TO = at(2016, 1, 1), at(2036, 1, 1)
CROSS_FROM, CROSS_TO = at(2024, 1, 1), at(2028, 1, 1)
CA_FROM, CA_TO = at(2024, 1, 1), at(2029, 1, 1)
LEAF_FROM, LEAF_TO = at(2026, 7, 1), at(2026, 9, 29)
RSA_LEAF_FROM, RSA_LEAF_TO = at(2026, 1, 1), at(2027, 6, 30)


def name(cn):
    return x509.Name([
        x509.NameAttribute(NameOID.COUNTRY_NAME, "US"),
        x509.NameAttribute(NameOID.ORGANIZATION_NAME, "Example Trust Services"),
        x509.NameAttribute(NameOID.COMMON_NAME, cn),
    ])


def key_usage(digital_signature, cert_sign, key_encipherment=False):
    return x509.KeyUsage(digital_signature=digital_signature, content_commitment=False,
                         key_encipherment=key_encipherment, data_encipherment=False,
                         key_agreement=False, key_cert_sign=cert_sign, crl_sign=cert_sign,
                         encipher_only=False, decipher_only=False)


def ca_cert(subject, key, issuer_name, issuer_key, digest, frm, to, path_len=None, eku=False,
            digital_signature=False):
    b = (x509.CertificateBuilder()
         .subject_name(subject).issuer_name(issuer_name).public_key(key.public_key())
         .serial_number(x509.random_serial_number())
         .not_valid_before(frm).not_valid_after(to)
         .add_extension(x509.BasicConstraints(ca=True, path_length=path_len), critical=True)
         .add_extension(key_usage(digital_signature, True), critical=True)
         .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False))
    if eku:
        b = b.add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH,
                                                   ExtendedKeyUsageOID.CLIENT_AUTH]), critical=False)
    return b.sign(issuer_key, digest)


def leaf_cert(hosts, key, issuer_name, issuer_key, digest, frm, to):
    rsa_leaf = isinstance(key, rsa.RSAPrivateKey)
    b = (x509.CertificateBuilder()
         .subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, hosts[0])]))
         .issuer_name(issuer_name).public_key(key.public_key())
         .serial_number(x509.random_serial_number())
         .not_valid_before(frm).not_valid_after(to)
         .add_extension(key_usage(True, False, rsa_leaf), critical=True)
         .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
         .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
         .add_extension(x509.SubjectAlternativeName([x509.DNSName(h) for h in hosts]), critical=False))
    return b.sign(issuer_key, digest)


def der(c):
    return c.public_bytes(serialization.Encoding.DER)


def der_len(n):
    if n < 0x80:
        return bytes([n])
    b = n.to_bytes((n.bit_length() + 7) // 8, "big")
    return bytes([0x80 | len(b)]) + b


def tlv(tag, body):
    return bytes([tag]) + der_len(len(body)) + body


SHA256_RSA_OID = bytes.fromhex("06092a864886f70d01010b")
SHA1_RSA_OID = bytes.fromhex("06092a864886f70d010105")


def resign_sha1(cert, key):
    """The DER of `cert` (signed sha256WithRSA) signed again with sha1WithRSA by `key`.

    The library refuses to sign a certificate with SHA-1, so the TBS gets its algorithm
    identifier swapped (same length) and the signature is made over it directly."""
    tbs = cert.tbs_certificate_bytes
    assert tbs.count(SHA256_RSA_OID) == 1
    tbs = tbs.replace(SHA256_RSA_OID, SHA1_RSA_OID)
    sig = key.sign(tbs, padding.PKCS1v15(), hashes.SHA1())
    alg = tlv(0x30, SHA1_RSA_OID + bytes([0x05, 0x00]))
    return tlv(0x30, tbs + alg + tlv(0x03, b"\x00" + sig))


def main():
    sha256, sha384, sha512 = hashes.SHA256(), hashes.SHA384(), hashes.SHA512()

    rootrk = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    rootrn = name("Example Root RSA")
    rootr = ca_cert(rootrn, rootrk, rootrn, rootrk, sha256, ROOT_FROM, ROOT_TO)

    root384k = ec.generate_private_key(ec.SECP384R1())
    root384n = name("Example Root P384")
    root384 = ca_cert(root384n, root384k, root384n, root384k, sha384, ROOT_FROM, ROOT_TO)
    cross384 = ca_cert(root384n, root384k, rootrn, rootrk, sha256, CROSS_FROM, CROSS_TO)
    ca256k = ec.generate_private_key(ec.SECP256R1())
    ca256n = name("Example CA P256")
    ca256 = ca_cert(ca256n, ca256k, root384n, root384k, sha384, CA_FROM, CA_TO, 0, eku=True,
                    digital_signature=True)
    leaf = leaf_cert(["example.com", "www.example.com", "*.api.example.com"],
                     ec.generate_private_key(ec.SECP256R1()), ca256n, ca256k, sha256, LEAF_FROM,
                     LEAF_TO)

    r4096k = rsa.generate_private_key(public_exponent=65537, key_size=4096)
    r4096n = name("Example CA R4096")
    r4096 = ca_cert(r4096n, r4096k, rootrn, rootrk, sha384, CA_FROM, CA_TO, 0)
    l3072 = leaf_cert(["www.example.org", "example.org"],
                      rsa.generate_private_key(public_exponent=65537, key_size=3072),
                      r4096n, r4096k, sha256, RSA_LEAF_FROM, RSA_LEAF_TO)
    l3072s512 = leaf_cert(["api.example.org"],
                          rsa.generate_private_key(public_exponent=65537, key_size=3072),
                          r4096n, r4096k, sha512, RSA_LEAF_FROM, RSA_LEAF_TO)
    r3072k = rsa.generate_private_key(public_exponent=65537, key_size=3072)
    r3072n = name("Example CA R3072")
    r3072 = ca_cert(r3072n, r3072k, rootrn, rootrk, sha384, CA_FROM, CA_TO, 0)
    l2048 = leaf_cert(["www.example.net", "example.net"],
                      rsa.generate_private_key(public_exponent=65537, key_size=2048),
                      r3072n, r3072k, sha256, RSA_LEAF_FROM, RSA_LEAF_TO)

    sha1root_k = rsa.generate_private_key(public_exponent=65537, key_size=4096)
    sha1root_n = name("Example Root R4096 SHA1")
    sha1root = resign_sha1(ca_cert(sha1root_n, sha1root_k, sha1root_n, sha1root_k, sha256, ROOT_FROM,
                                   ROOT_TO), sha1root_k)
    s512ca_k = rsa.generate_private_key(public_exponent=65537, key_size=4096)
    s512ca_n = name("Example CA R4096 SHA512")
    s512ca = ca_cert(s512ca_n, s512ca_k, sha1root_n, sha1root_k, sha512, CA_FROM, CA_TO, 0)

    certs = [
        ("LEAF_HEX", "example.com leaf, ECDSA P-256, ecdsa-with-SHA256 by CA P256", leaf),
        ("CA_P256_HEX", "Example CA P256, ECDSA P-256, ecdsa-with-SHA384 by Root P384", ca256),
        ("ROOT_P384_HEX", "Example Root P384, ECDSA P-384, self-signed", root384),
        ("CROSS_P384_HEX", "Example Root P384 cross-signed by Example Root RSA (sha256WithRSA)",
         cross384),
        ("ROOT_RSA_HEX", "Example Root RSA, RSA-2048, self-signed", rootr),
        ("RSA4096_CA_HEX", "Example CA R4096, RSA-4096, sha384WithRSA by Root RSA", r4096),
        ("RSA3072_LEAF_HEX", "www.example.org, RSA-3072, sha256WithRSA by CA R4096", l3072),
        ("RSA3072_SHA512_LEAF_HEX", "api.example.org, RSA-3072, sha512WithRSA by CA R4096", l3072s512),
        ("RSA3072_CA_HEX", "Example CA R3072, RSA-3072, sha384WithRSA by Root RSA", r3072),
        ("RSA2048_LEAF_HEX", "www.example.net, RSA-2048, sha256WithRSA by CA R3072", l2048),
        ("SHA512_CA_HEX", "Example CA R4096 SHA512, RSA-4096, sha512WithRSA by Root R4096 SHA1", s512ca),
        ("SHA1_ROOT_HEX", "Example Root R4096 SHA1, RSA-4096, self-signed with sha1WithRSA", sha1root),
    ]
    out = []
    for ident, what, c in certs:
        d = c if isinstance(c, bytes) else der(c)
        out.append(f"// {what} ({len(d)} bytes)")
        out.append(f'let {ident}: string = "{d.hex()}"')
    sys.stdout.write("\n".join(out) + "\n")


if __name__ == "__main__":
    main()
