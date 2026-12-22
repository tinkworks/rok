# rok: encryption from proven code

Which proven code exists for the algorithms TLS 1.3 needs, and how rok could use it without losing the proof (#61). A study: no code, no
test vectors and no dependency come with it. Everything was read on 2026-12-22, at the commit or version named; the tags, such as [N2], are
in [inspiration.md](inspiration.md). What a project says of itself is marked as its claim. Licenses are our reading of the license files,
and not legal advice. Choices marked *ours* are proposals.

**The owner decided, 2026-12-22: rok's first versions have no encryption.** rok is to become good and stable first; encryption comes to the standard library later. The rest of
this page is kept for then, and its recommendations are not a plan. [What was decided](#the-owners-choices) stands before the choices.

## The answer

- **Proven code exists for each algorithm on the list, but for RSA only PSS:** we found no proven PKCS#1 v1.5 signature check. No project
  has the whole list.
- **On arm64, the only processor `quick` writes for, s2n-bignum [N2] is the one source of proved machine code as routines to take.** It
  covers X25519, Ed25519's arithmetic, P-256, RSA's big numbers and the inner loops of AES-GCM. AWS-LC's proofs [N14] cover its own
  SHA-384 and SHA-512 assembly on two Arm server cores, inside AWS-LC.
- **For arm64, SHA-256, HMAC, HKDF and ChaCha20-Poly1305 are proved only above the machine.** HACL\* [N8] proves them in F\* and extracts
  C from that. On x86-64, Vale [N8] also proves SHA-256 and Poly1305 in assembly.
- **A proof covers the code that was proved.** Two kinds of proven code keep their proof when rok uses them:
  - **s2n-bignum's machine code:** its proofs are about exact instruction words. If rok's bytes equal those words, the proof is about rok's bytes,
    and rok can check that word by word. It still assumes a right call and more (way 2, "What stays trusted").
  - **fiat-crypto's generated arithmetic [N1]:** the proof of the arithmetic holds through a rok printer of fiat-crypto's own. The printer
    is trusted, as fiat-crypto's printers are today.
- **Our recommendation** (*ours*):
  1. Test vectors and differential tests first.
  2. Then X25519 from s2n-bignum on arm64. Its `curve25519_x25519_byte_alt` is 3,941 instruction words with no vector instruction. It is
     proved to compute RFC 7748's function, with the same instructions and addresses for every secret, and to stay within its memory.
  3. Then the rest of s2n-bignum.
  4. Everything that no proven arm64 code covers is rok's own code, checked by vectors and differential tests.
- **Taking proven code into a rok program needs a rule of inspiration.md changed, and s2n-bignum's also an exception from frame
  pointers in every function** (design.md, goal 5). That is the owner's choice (the last section). A crate that only the compiler or its
  tests use needs neither.

## What exists

**Proved** below means: *result*, the right result against a specification; *memory*, no access outside the given buffers; *time*,
instructions and addresses don't depend on secrets. *Source* means the property is proved of the source program and not of the machine code.

### The projects

| Tag | Read at | Prover | Trusted besides the prover | License (files read) | Maintained |
|---|---|---|---|---|---|
| N1 fiat-crypto | [`88d4884`](https://github.com/mit-plv/fiat-crypto/tree/88d4884b1206953d47654a6d91b0fab7849a4866), 2026-12-18 | Rocq | Every printer but Bedrock2's: the README's "Status of Backends" says only Bedrock2's has proofs, and those stop before its text. Also the C or Rust compiler | `MIT OR Apache-2.0 OR BSD-1-Clause` (`COPYRIGHT`). The generated files carry no header; `fiat-rust/Cargo.toml` names the same three | Yes. Crate `fiat-crypto` 0.3.0 |
| N2 s2n-bignum | [`2f812f5`](https://github.com/awslabs/s2n-bignum/tree/2f812f528d7095f2a3f016be6ca2f610b4f2a0f8), 2026-12-21 | HOL Light | The models of arm64 and x86-64, the ELF reader, the C headers, and that the processor's time follows the instructions (`SOUNDNESS.md`). Specifications are HOL Light's, such as `rfcx25519` in its `EC/x25519.ml` at `a2a2741` [N15] | `Apache-2.0 OR ISC OR MIT-0` (`LICENSE`, and the header of each file named here). The four AES-GCM `_alt` kernels are Apache-2.0 only, with OpenSSL's notice (README, "AES code"). Some ML-KEM files differ | Yes |
| N8 HACL\*, Vale, EverCrypt | [`f557259`](https://github.com/hacl-star/hacl-star/tree/f557259007db9933442dde10aa995c1b00bd3446), 2026-10-29 | F\* with Z3 | Its F\* specifications, KaRaMeL's translation to C, and the C compiler. For Vale: its machine model, its printer and the assembler. Some lemmas are admitted, for example in `specs/lemmas/Spec.P256.Lemmas.fst` | Apache-2.0. The generated C is also MIT (README, `dist/LICENSE.txt`) | Maintenance mode: fixes, no new features (README) |
| N9 libcrux | [the commit of 2026-12-17](https://github.com/celabshq/libcrux/tree/ba253df469d83ff57f7bf2b94a17547fbb49f862) | HACL\*'s, then a C-to-Rust translation (arXiv 2412.15042) | As HACL\*, plus that translation and rustc. Its Readme says compiled code is not verified to be side-channel resistant | Apache-2.0 (`Cargo.toml`) | Yes; pre-release, every crate below 0.1 |
| N10 Jasmin | [`f7560ed`](https://github.com/jasmin-lang/jasmin/tree/f7560ed59e7dd87ba4832e37db5bcb0990997d03), 2026-12-17 | Rocq for the compiler, EasyCrypt for programs | The compiler's front end and its printer, and the assembler | MIT (`LICENSE`) | Yes. An arm64 back end since 2026.09.0 (`CHANGELOG.md`), with no vector instructions (`proofs/compiler/armv8a_instr_decl.v`) |
| N11 formosa-libjade | [`c9d8d29`](https://github.com/formosa-crypto/formosa-libjade/tree/c9d8d2900b3c9fde6b343d297aa939cad3fa618f), 2026-12-17 | EasyCrypt | Per `docs/assurance.md`: the specifications, the assembler, and constant time through the compiler, which is not machine-checked for the current version | `CC0-1.0 OR Apache-2.0` | Yes. Only ML-KEM, ML-DSA and SHA-3, only x86-64 with AVX2. The old libjade, `89c3860`, is archived |
| N13, N14 AWS-LC and its SAW proofs | [`c222231`](https://github.com/aws/aws-lc/tree/c2222315da04a0be70efeed844768699db0005bd); aws-lc-verification [`7973024`](https://github.com/awslabs/aws-lc-verification/tree/797302470c1703cbb1a3a6fa98daffef0bfd3d80) | SAW with Cryptol; NSym for arm64 assembly | Clang 10 or 14 output, both tools' models, that the two fit together, and many listed limits | AWS-LC: per part, new code `Apache-2.0 OR ISC`. Proofs: Apache-2.0 | The proof repository says its future work is s2n-bignum and CBMC (README) |

### Algorithm by algorithm

Only rows with something proven. *Neither* lists projects we read that have nothing for it.

**SHA-256, SHA-384, SHA-512.** Neither: s2n-bignum, fiat-crypto. s2n-bignum's `arm/proofs/sha256.ml` models the processor's SHA
instructions; it is not a routine.

| Project | Form, processors | Proved |
|---|---|---|
| HACL\* | Portable C; SHA-256 also as Vale assembly for x86-64 with SHA instructions | Result, memory, time (source; Vale: of the assembly) |
| libcrux-sha2 0.0.11 | Rust from HACL\*'s C, portable | As HACL\*. Its README: wiping the state was added by hand, outside the proof |
| AWS-LC | Its own C and assembly. SHA-384 and SHA-512 only, x86-64 and Neoverse N1 or V1 | Result, with listed limits. We found no time proof |

**HMAC and HKDF.** Neither: s2n-bignum, fiat-crypto.

| Project | Form, processors | Proved |
|---|---|---|
| HACL\* | Portable C. The HKDF specification cites RFC 5869 | Result, memory, time (source) |
| libcrux-hmac, libcrux-hkdf 0.0.11 | Rust from HACL\* | As HACL\* |
| AWS-LC | HMAC-SHA-384 on x86-64. Its HKDF row is commented out of the table | Result, with limits |

**AES-GCM.** Neither: fiat-crypto; HACL\* has no portable AES. libcrux-aes is marked "pre-verification" in its README.

| Project | Form, processors | Proved |
|---|---|---|
| s2n-bignum | arm64 with AES and PMULL, and SHA-3 for the `_alt` forms: AES-128 and AES-256, whole 16-byte blocks only. The round keys, the table of powers of the hash key, associated data, the last partial block and the tag are left to the caller (README, "AES code") | Result; memory and time (`_SAFE` theorems in each `arm/proofs/aes*_gcm_*.ml`) |
| Vale, in HACL\* | x86-64 with AES-NI and CLMUL | Result, memory, time (of the assembly) |
| AWS-LC | AES-256-GCM, x86-64 without AVX-512 | Result, for lengths that are multiples of 16, with no associated data, a 12-byte IV and a 16-byte tag |

**ChaCha20-Poly1305.** Neither: s2n-bignum. Jasmin's ChaCha20 and Poly1305 for x86-64 were proved in a 2020 paper [N10]; formosa-libjade
doesn't have them.

| Project | Form, processors | Proved |
|---|---|---|
| HACL\* | Portable C; 128-bit vector C, which its docs say runs on Neon too; 256-bit for AVX2. Poly1305 also as Vale assembly for x86-64 | Result, memory, time (source). One `assume val` in `Hacl.Impl.Chacha20Poly1305.fst` |
| libcrux-chacha20poly1305 0.0.12 | Rust from HACL\*'s portable C | As HACL\* |
| fiat-crypto | Poly1305's field, 2^130 - 5; in Bedrock2 also a ChaCha20 block (`src/Bedrock/End2End/RupicolaCrypto/ChaCha20.v`) | Result. No whole cipher |

**X25519.**

| Project | Form, processors | Proved |
|---|---|---|
| s2n-bignum | arm64: four forms, where `_byte` takes and gives bytes and `_alt` uses no vector instruction. x86-64: two | Result, against `rfcx25519`, which follows RFC 7748's clamping. Memory and time for arm64's `curve25519_x25519_byte` and `_byte_alt` and for both x86-64 forms; we found none for arm64's `curve25519_x25519` and `_alt` |
| HACL\* | Portable C with 51-bit limbs; Vale x86-64 with BMI2 and ADX | Result, memory, time (source; Vale: of the assembly) |
| fiat-crypto | The field, in C, Rust, Go and Zig; a whole X25519 in Bedrock2 (`src/Bedrock/End2End/X25519/`) | Result. We found no time proof |
| libcrux-curve25519 0.0.11 | Rust from HACL\* | As HACL\* |

**P-256: ECDH and ECDSA.**

| Project | Form, processors | Proved |
|---|---|---|
| s2n-bignum | arm64 and x86-64: the field, the scalars modulo n, the inverse, point addition and doubling, scalar multiplication. No ECDSA, and no double scalar multiplication for P-256 | Result. On arm64, memory and time for `p256_montjscalarmul`, `p256_montjadd`, `p256_montjdouble` and `bignum_montinv_p256`; we found none for `p256_scalarmul`, `p256_scalarmulbase` and the field's own routines, such as `bignum_montmul_p256`, which ECDH also needs |
| HACL\* | Portable C, ECDH and ECDSA | Result, memory, time (source). Admitted lemmas, restricted in its PR #1080 |
| fiat-crypto | The field and the scalar field; point code in Bedrock2 (`src/Bedrock/P256/`) | Result |
| libcrux-p256, libcrux-ecdsa 0.0.11, 0.0.12 | Rust from HACL\* | As HACL\* |

**Ed25519.**

| Project | Form, processors | Proved |
|---|---|---|
| HACL\* | Portable C: signing and checking | Result, memory, time (source). Admitted lemmas |
| s2n-bignum | arm64 and x86-64: point addition and doubling, decoding, encoding, both scalar multiplications, the scalars modulo the group order. No SHA-512, so no whole signature | Result. On arm64, memory and time for all of these but point addition and doubling by themselves |
| fiat-crypto | The field and the scalar field | Result |
| libcrux-ed25519 0.0.12 | Rust from HACL\* | As HACL\* |

**RSA signature checks.** We found nothing proven for PKCS#1 v1.5 in any project here. TLS 1.3 uses it only for signatures in
certificates ([RFC 8446, 4.2.3](https://www.rfc-editor.org/rfc/rfc8446#section-4.2.3)).

| Project | Form, processors | Proved |
|---|---|---|
| HACL\* | Portable C, RSA-PSS. The specification cites RFC 8017 | Result, memory, time (source) |
| s2n-bignum | arm64 and x86-64: `bignum_modexp`, Montgomery multiplication, Karatsuba | Result. We found no memory or time theorem in the arm64 proofs of `bignum_modexp` and `bignum_montmul`; a check uses public values only |
| libcrux-rsa 0.0.11 | Rust from HACL\*, PSS only | As HACL\* |

## How rok could use it

inspiration.md has three rules that matter here:

- **Ideas, not code:** rok's code and tests are ours, and nothing is translated line by line.
- **No binaries:** nothing built by someone else is committed.
- **A dependency is not a copy:** crates come only through crates.io, checked by `deny.toml`.

| Way | Costs | What stays proved | Rules |
|---|---|---|---|
| 1. A rok back end for fiat-crypto | A printer in Rocq, in their repository, maintained by us | The arithmetic, with the printer and rok's compiler trusted | Generated code isn't ours: an exception |
| 2. s2n-bignum's machine code | Reading its `.S` files (C preprocessor, macros, about 40 kinds of instruction), or taking the words from the proof file; the check against the proofs | The routine's proof, if the words match and rok calls it as the proof assumes | Not ours: an exception. "No binaries" holds if the source text or a hash is committed, not the words |
| 3. A crate | One dependency, maybe a license in `deny.toml` | Only inside the compiler or its tests | Allowed today |
| 4. rok's own code | Writing and testing it; proofs much later | Nothing until a proof is made | Allowed today |

### 1. A rok back end for fiat-crypto

- **What it takes.** Each fiat-crypto output language is one printer in `src/Stringification/`: Rust is 512 lines and Go 595. The README
  asks that whoever adds one maintains it.
- **rok has no 128-bit integer.** The Rust printer's 64-bit output multiplies into `u128`. rok would need #40's multiplication that gives
  both halves, or the 32-bit output, which needs only `u64`. Its JSON output, "experimental" in the README, could be read by rok instead.
  That reader would be a printer of our own, trusted the same way.
- **It covers only arithmetic.** That means fields and scalars, the 2^130 - 5 of Poly1305, and in Bedrock2, which no printer reaches, the
  X25519 and P-256 point code. The ladder and the encodings would still be rok's.
- **Constant time.** fiat-crypto proves none. Its output is straight-line code with masks, which the rules of `secret` allow. Its C output
  hides masks from the compiler with an empty `asm` (`--use-value-barrier`); its Rust output doesn't.
- **What stays proved.** The internal program is proved. Trusted: the printer, rok's compiler from parsing to `quick`, and the processor.
  That is the same position as fiat-crypto's C and Rust output today.

### 2. s2n-bignum's machine code

- **What is proved.** Each proof file lists the instruction words it proves, read from the object file of s2n-bignum's own build. For
  example, `arm/proofs/curve25519_x25519_byte_alt.ml` lists 3,941. Its `SOUNDNESS.md` says that a project that assembles the `.S` files
  again has no systematic check today that its bytes are the proved ones.
- **The check that keeps the proof** (*ours*). Whichever way the code gets in (choice 2), the words that rok puts into a program are compared
  with the proved list at the same commit. A difference fails the build of the library. Then the proof is about rok's bytes, and rok's
  encoder, if it has one, isn't trusted. Best is to compare once more in the linked program, so that the linker isn't trusted for them either.
  - A CI job fetches the pinned proof files and compares the committed list, or a hash of it, with theirs.
  - graviola [N12] takes s2n-bignum's routines into Rust's inline assembly with a script that runs `cpp`, `as` and `objdump`
    (`admin/parse-asm/`). We found no such check there.
- **What stays trusted,** also when every word matches:
  - **rok's call.** For `curve25519_x25519_byte_alt` the proof assumes: the three addresses in x0 to x2; a stack pointer that is a multiple
    of 16; 368 bytes free below it that overlap neither the code nor the three buffers; a result that doesn't overlap the code; and memory
    that may be read and written. The compiler has to count those 368 bytes when it works out a task's stack.
  - **Everything between the check and the processor:** the comparing tool, the linker, the signature, the system's loader, and that nothing
    changes the code afterwards.
  - **The proof itself:** HOL Light, s2n-bignum's model of the processor, its specification, and that its own CI ran the proof at the pinned
    commit. rok compares words and doesn't run the proof again.
  - **What the model leaves out** (`SOUNDNESS.md`): what a processor does after guessing a branch wrong, how long an instruction takes, and
    whether a routine uses memory below its stack pointer.
- **How the code gets into a program.** The routines can be artifacts of rok's, as the runtime's functions are. For one that refers to no
  data, as `curve25519_x25519_byte_alt` doesn't, the linker needs nothing new. The other way is a library of object code linked from outside, which isn't possible today:
  - The linker reads no outside object file, and imports only from dynamic libraries (docs/link.md).
  - A dynamic library built on the user's machine is a binary that no proof check sees.
  - design.md, under "Designed in now for later goals", allows inline assembly only in modules that a project lists as trusted. The
    library's module for these routines would be one.
- **Frame pointers.** link.md (rule 6) gives every function a frame, without exception. These routines set up none, and a prologue would
  change the proved words. x29 stays the caller's, so a stack sampled inside one lacks the function that called it, unless the sampler
  also looks at x30.
- **`secret`.** For rok the routines are declared as `extern` functions with secret parameters, which secrets.md (rule 10) allows only in
  the library.
  - The `_SAFE` theorems prove that the instructions run and the addresses used are the same for every secret, for the routines that have
    them. That each instruction takes the same time is assumed, not proved. So rok still checks each one against Arm's list for DIT, and
    DIT has to be on.
  - We found nothing in the proofs about what is left in registers or on the stack afterwards. So rok's wrapper clears x0 to x17,
    the flags and the stack that the routine used (368 bytes for X25519), as rule 13 asks.
  - The hardware's part is DIT, which rok's start function sets (secrets.md, step 6). On Apple's M1 and M2, the prefetcher that
    secrets.md names stays: s2n-bignum keeps secrets out of addresses, but a secret value stored in memory may still look like one.
  - The routine doesn't check for a result of all zeros, which TLS 1.3 must refuse (RFC 8446, 7.4.2). rok's wrapper does that, in the
    same time for every value. The routine ignores the top bit of the point and fixes the scalar's bits itself, as RFC 7748 asks.
- **Systems and processors.**
  - macOS and Linux on arm64 take the same code; s2n-bignum's headers change only symbol names and visibility for macOS. On arm64,
    `curve25519_x25519_byte`, `_byte_alt`, `p256_montjscalarmul` and `bignum_modexp` don't use x18, which macOS keeps for itself.
  - x86-64 has its own code and proofs, with separate proofs for Windows' calling convention. rok has no x86-64 encoder of its own (Cranelift
    writes x86-64), so x86-64 needs one, or the outside library.
  - The fast x86-64 forms need BMI2 and ADX; the `_alt` forms don't.
  - AES-GCM needs vector instructions, which rok's encoder and emulator don't have yet (docs/codegen.md).
- **License.** MIT-0 asks for no notice, so the `.S` files of the routines named here could be committed under it. Their header names all
  three licenses.
- **Not on crates.io.** aws-lc-sys 0.48.0 ships the `.S` files, but not the proofs. Its license expression includes ISC and BSD-3-Clause,
  which `deny.toml` doesn't allow.

### 3. A crate, until rok compiles itself

- **A rok program's library is rok code in `std/`** (docs/library.md), so a crate reaches no rok program. rok's linker can't link objects
  that rustc made.
- **So a crate serves the compiler and its tests.** The linker already hashes with the `sha2` crate, which isn't proven. And a crate is the
  other side of a differential test.
- **Candidates** (versions on crates.io, 2026-12-22):

  | Crate | License | Why it might serve |
  |---|---|---|
  | `libcrux-*` | Apache-2.0 | HACL\*'s proofs, portable Rust |
  | `graviola` 0.4.6 | `Apache-2.0 OR ISC OR MIT-0` | s2n-bignum's routines; it calls itself very new |
  | `fiat-crypto` 0.3.0 | `MIT OR Apache-2.0 OR BSD-1-Clause` | Fields only |
  | `aws-lc-rs` 1.20.0 | its license includes ISC | Needs a C compiler |
  | `ring` 0.17.14 | `Apache-2.0 AND ISC` | Its license; the issue measures speed against it |

- **What stays proved:** what the crate's proof says, inside the compiler. Nothing in a rok program.

### 4. rok's own code

- **It meets every rule today, and nothing is proved.** The checks are vectors, differential tests against a crate, and the emulator's
  marks (secrets.md, "Testing the finished machine code"). An outside review comes before anyone relies on it (design.md, goal 16).
- **Later, a proof through the Lean export** (docs/verify.md). It is far from that:
  - The export has no `secret`, `choose` or vectors. It has no multiplication that gives both halves, and no model of release builds.
  - It uses no Mathlib. Unless that changes, a field such as 2^255 - 19 and its algebra would be written and proved from the start.
  - A proof would be about the model of the MIR. Lowering and `quick` stay trusted (verify.md, "What is trusted").
  - SHA-256 and ChaCha20 are the nearest targets: 32-bit words, rotations and additions, with no field.
  - For scale: HACL\*'s copyright runs from 2016, and it covers more of this list than any other project here.

## Constant time through a compiler

**What is known.**

- In 2018, Clang and GCC were shown to remove constant-time idioms [N22].
- A study of 44,604 compiled targets found secret-dependent branches and accesses that the compiler added, in well-kept libraries [N20].
- Clang 15 to 18 turned a mask in Kyber's reference code into a branch at some optimization levels, and its finder recovered a key from it
  (CVE-2024-37880) [N21].
- Rust's [`black_box`](https://doc.rust-lang.org/1.92.0/core/hint/fn.black_box.html) promises nothing for this, in its own words.
- LLVM's `ct.select` is proposed in llvm-project PRs #166702 and #166703, both open on 2026-12-22 [N25].
- A proof that a compiler keeps constant time exists for a version of CompCert [N23]. Jasmin's compiler is designed to keep it, but
  formosa-libjade's documentation says that is not machine-checked for the current Jasmin [N11].

**How each project deals with it.**

| Project | How |
|---|---|
| s2n-bignum | No compiler: the proofs are about the bytes, and time is a theorem |
| Vale | A verified leakage check on the assembly |
| Jasmin | A constant-time checker on the source, and a compiler designed to keep it |
| HACL\* | Secret integers in F\*; the C compiler is trusted |
| fiat-crypto | An empty `asm` around masks in C. Nothing in Rust |
| libcrux | Source only; it says so |
| AWS-LC | `value_barrier_w`, an empty `asm` |

**What rok's back ends would have to promise.**

- **For routines from s2n-bignum, rok's compiler makes only the wrapper.**
- **For fiat-crypto's output and rok's own code, `quick` would promise what secrets.md lists:**
  - a marked value only in the listed instructions;
  - `choose` as `csel`;
  - no secret in registers that calls keep;
  - wiping.

  secrets.md found that `quick` already makes a ChaCha20 block with no branch or address on secrets. It also found what it leaves behind.
- **Cranelift promises nothing.** Its issue #5617 has been open since 2023-01-21 [N24]. At `ff72488` (2026-12-22):
  - An integer `select` becomes `cmov` on x86-64 and `csel` on arm64.
  - On x86-64, a `select` of floats or vectors becomes a jump around a move (`XmmCmove`, `x64/inst/emit.rs`). On arm64, a vector select
    branches (`VecCSel`, `aarch64/inst/emit.rs`).
  - The mid-end rewrites `select` (`opts/selects.isle`).

  So what secrets.md chose holds here too: code with secrets goes through `quick`. Every routine, proven or not, also runs once under the
  emulator's marks as a second look, once the emulator has its instructions.

## Test material

Copy nothing yet. The licenses allow copying with their notices, but inspiration.md says rok's tests are ours; that is the owner's choice
(below).

| Source | Algorithms | Size | License | Our reading |
|---|---|---|---|---|
| RFCs: 8439 (section 2 and Appendix A), 7748 (5.2), 8032 (7.1), 5869 (Appendix A), 4231 (4.2 to 4.7), 8448 (TLS 1.3 traces) | ChaCha20-Poly1305, X25519, Ed25519, HKDF, HMAC-SHA-2, whole handshakes | A few KB each; RFC 8448 is 159 KB | IETF Trust TLP 5.0, section 4: code components are under the Revised BSD license, and the Trust's list of code components includes tables of values. RFC 4231 is from 2005, before RFC 5378, which makes it less clear [N19] | May be copied, with the BSD notice and the RFC named |
| FIPS 180-4, FIPS 197 examples | SHA-2, AES | Small | US government work | Not checked |
| Project Wycheproof, `cb2308f` [N16] | All but plain SHA-2: HMAC, HKDF, AES-GCM, ChaCha20-Poly1305, X25519, P-256 ECDH and ECDSA, Ed25519, RSA PKCS#1 v1.5 and PSS checks | 359 files, 113 MB in all. The 18 for these algorithms are 3.9 MB | Apache-2.0 (`LICENSE`); no notice in the files | May be copied into a folder of their own, with the license |
| NIST CAVP files and ACVP-Server JSON [N18] | SHA-2, HMAC, AES-GCM, ECDSA and RSA checks, ECDH, HKDF | CAVP: `gcmtestvectors.zip` 9.2 MB, `shabytetestvectors.zip` 4.9 MB, `186-3rsatestvectors.zip` 4.7 MB | Not under copyright in the US (17 U.S.C. 105). NIST asks for its notice and an acknowledgement, and for changes to be marked | Small parts may be copied; fetch the large ones by pinned URL and SHA-256 |
| C2SP CCTV, `b88c4b2` [N17] | Ed25519 edge cases | 351 KB | `ed25519/` has its own BSD-3-Clause. The repository has no license at its root | Only `ed25519/`, with its notice |

A test that finds no vector file fails; it doesn't pass with nothing checked (AGENTS.md).

## Recommendation and order

*Ours*, from before the owner's decision, and on hold with it: no step starts now, and steps 1 and 2 would commit what isn't to be committed. Each step is small and useful by itself.

| | What | Needs from rok that doesn't exist yet |
|---|---|---|
| 1 | Vectors and a differential harness: a rok function on bytes, run in the emulator, against a crate | The owner's choices 3 and 4; a test that calls a rok function with bytes and reads bytes back |
| 2 | **X25519 from s2n-bignum's `curve25519_x25519_byte_alt`, arm64, macOS** | Choices 1 and 2. An artifact from the proof's words, or a reader for the `.S` file, with the word check. An `extern` with secrets in `std`, and a wrapper that wipes. DIT at the start, and the emulator's marks (secrets.md steps 1 to 6) |
| 3 | SHA-256, SHA-384, SHA-512, HMAC, HKDF in rok. AWS-LC's proof of SHA-384 and SHA-512 is for a Linux build on two server processors, with listed gaps | `+%` and rotations (#40); `secret` (secrets.md steps 2 to 4) |
| 4 | ChaCha20-Poly1305 in rok | As 3, and a multiplication that gives both halves, for Poly1305 |
| 5 | P-256, which TLS 1.3 requires (RFC 8446, 9.1), Ed25519's arithmetic and RSA's `bignum_modexp` from s2n-bignum. ECDSA, Ed25519's encoding and RSA's padding in rok | As 2; the hashes of step 3 |
| 6 | AES-128-GCM with SHA-256, the suite that TLS 1.3 requires, and AES-256-GCM: the inner loops from s2n-bignum; AES's key expansion, the hash key's table, GCM's tag, associated data and last block in rok, all unproven and most on secrets | Vector, AES and PMULL instructions in the encoder and the emulator |
| 7 | A fiat-crypto back end, if Poly1305's field or x86-64 needs proven arithmetic | Choice 1; both halves of a multiplication, or 32-bit limbs |
| 8 | x86-64 | An x86-64 encoder for s2n-bignum's x86 code, and a way to hold Cranelift to secrets |
| 9 | An outside security review before anyone relies on it | Steps 1 to 6 here, and secrets.md steps 1 to 7 |

## The owner's choices

**Decided, 2026-12-22,** after this study:

- **No encryption, TLS or HTTPS in rok's first versions.**
- **Later rok gets its own implementation,** and local experiments swap it with s2n-bignum's proven code, to check rok's.
- **Those experiments aren't committed.** The rules "ideas, not code" and "no binaries" stand.
- **Neither Wycheproof's files nor a crate for comparison,** `ring` or `libcrux-*`, comes into the repository.

What follows are the choices as they were put. Choice 5, on RSA, is open until encryption is built.

1. **Proven code that isn't ours.**
   - (a) Keep "ideas, not code". Only rok's own code goes in, and nothing in a program is proven.
   - (b) An exception for s2n-bignum's routines, checked word by word against their proofs. They have no frame pointer, so it is an
     exception from goal 5 too.
   - (c) As (b), and fiat-crypto's generated arithmetic too.

   Costs: (a) keeps the algorithms of goal 16, but no proof covers rok's code; (b) brings in an encoder and a check; (c) adds a Rocq printer to maintain.
   *We recommend (b) now and (c) when step 7 needs it.*
2. **How s2n-bignum's code gets in.**
   - (a) The list of words from the proof file, committed as text with each instruction's name beside it, as it stands there. A CI job compares
     it with the proof file at the pinned commit. It needs no encoder, but the words are what an assembler made, so "no binaries" needs an
     exception too.
   - (b) Its `.S` files, committed under `std/`, with a hash of each proved word list. rok then needs a reader for them: the C preprocessor's
     macros and an assembler for the instructions used.
   - (c) The build fetches either at a pinned commit, which needs the network.
   - (d) The user's C tools build an object library, which the linker would have to read, and which no proof check sees.

   *We recommend (a)*: it is the least new code, works offline, and is the very list that the proof is about.
3. **Test vectors.**
   - (a) Copy the RFC vectors and the 18 Wycheproof files (3.9 MB) into a folder of their own, with their licenses.
   - (b) Fetch all of them at a pinned commit.

   Costs: (a) breaks "we write all of rok's tests" for data; (b) makes tests need the network. *We recommend (a), with NIST's large
   files fetched by a nightly job.*
4. **A crate for differential tests and speed.**
   - (a) `ring`: the issue asks for speed against it, but its license needs ISC in `deny.toml`.
   - (b) `libcrux-*` (Apache-2.0), whose results come from proven code.
   - (c) Both.

   *We recommend (c)*, as development dependencies only.
5. **RSA PKCS#1 v1.5, which nothing proves.**
   - (a) rok's own code, checked by Wycheproof.
   - (b) Refuse such certificates.

   Costs: (a) is unproven code that decides whom to trust; (b) fails with servers whose certificate chain is signed that way, and leaves
   out what RFC 8446 (9.1) requires. *We recommend (a)*: it compares public bytes.

## What we couldn't check

- What fiat-crypto's ChaCha20 block in Bedrock2 assumes, and whether its Poly1305 goes beyond the field.
- The exact statement of each s2n-bignum theorem: we read the X25519 ones, and found the `_SAFE` theorems by name.
- Which lemmas HACL\*'s proofs of P-256 and Ed25519 still admit, beyond the files named.
- Whether the Trust's "tables of values" covers RFC test vectors.
- FIPS example pages.
- What the old libjade proved of its x86-64 X25519.
- How fast any of this is in rok.
