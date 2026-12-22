//! The SPIR-V writer, validator and text form on whole modules. `tests/fixtures/spirv/` holds each kernel's text, and
//! what `spirv-val` said of the same bytes, so a changed module fails until somebody asks it again: docs/spirv.md.

mod kernels;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use rok::codegen::spirv::{Access, BuiltIn, Capability, Error, Fence, FloatRule, Module, Num, Op, Spirv, Step, Value, text, validate};
use sha2::{Digest, Sha256};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/spirv").join(name)
}

fn module(name: &str) -> Spirv {
    let (_, write) = kernels::ALL.iter().find(|kernel| kernel.0 == name).expect("a kernel");
    write().expect("a module")
}

/// Writes what was got beside the build, so that a wanted change can be copied over the fixture.
fn assert_same(name: &str, got: &str) {
    let want = fs::read_to_string(fixture(name)).unwrap_or_default();
    let new = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::write(&new, got).expect("write what was got");
    assert!(got == want, "{name} differs from {}", new.display());
}

#[test]
fn each_kernel_is_valid_and_reads_as_its_text() {
    for (name, write) in kernels::ALL {
        let module = write().expect(name);
        assert_eq!(validate(&module.words), Ok(()), "{name}");
        assert_eq!(write().expect(name), module, "the same calls give the same bytes");
        assert_same(&format!("{name}.txt"), &text(&module.words).expect(name));
    }
}

#[test]
fn a_module_declares_only_what_it_uses() {
    let count = |name: &str, what: &str| text(&module(name).words).expect("text").lines().filter(|line| line.starts_with(what)).count();
    assert_eq!(count("find", "OpCapability"), 1);
    assert_eq!(count("rest", "OpCapability"), kernels::REST_NEEDS.len() + 1);
    assert_eq!(count("rest", "OpExtension"), 2);
}

#[test]
fn marks_are_where_their_code_starts() {
    let add = module("add");
    assert_eq!(add.marks.iter().map(|mark| mark.source).collect::<Vec<_>>(), [10, 20]);
    let ops = add.marks.iter().map(|mark| add.words[mark.code as usize / 4] & 0xffff);
    assert_eq!(ops.collect::<Vec<_>>(), [Op::Load as u32, Op::AccessChain as u32]);
    assert_eq!(add.bytes()[..4], [3, 2, 0x23, 7]);
}

/// A module with one buffer of `u32` and an open kernel, for one wrong use.
fn wrong(use_it: impl FnOnce(&mut rok::codegen::spirv::Function<'_>, Value, Value) -> Result<(), Error>) -> Error {
    let mut m = Module::new([]);
    let u32_ = m.num(Num::I32).expect("u32");
    let buffer = m.buffer(0, 0, u32_, 4, Access::ReadOnly).expect("a buffer");
    let mut f = m.kernel("wrong", [1, 1, 1]).expect("a kernel");
    let i = f.builtin(BuiltIn::LocalInvocationIndex).expect("an index");
    use_it(&mut f, buffer, i).expect_err("a wrong use")
}

#[test]
fn a_wrong_use_in_a_function_is_an_error() {
    let element = |i| [Step::Field(0), Step::Index(i)];
    assert_eq!(wrong(|f, _, i| f.binary(Op::FAdd, i, i).map(drop)), Error::WrongType(Op::FAdd));
    assert_eq!(wrong(|f, _, i| f.binary(Op::Load, i, i).map(drop)), Error::WrongType(Op::Load));
    assert_eq!(wrong(|f, buffer, _| f.binary(Op::IAdd, buffer, buffer).map(drop)), Error::WrongType(Op::IAdd));
    assert_eq!(wrong(|f, buffer, _| f.load(buffer).map(drop)), Error::WrongType(Op::Load));
    assert_eq!(wrong(|f, _, i| f.load(i).map(drop)), Error::WrongType(Op::Load));
    assert_eq!(wrong(|f, buffer, i| f.access(buffer, &[Step::Index(i)]).map(drop)), Error::WrongType(Op::AccessChain));
    assert_eq!(wrong(|f, buffer, _| f.access(buffer, &[Step::Field(1)]).map(drop)), Error::WrongType(Op::AccessChain));
    assert_eq!(wrong(|f, buffer, i| f.access(buffer, &element(i)).and_then(|to| f.store(to, i))), Error::ReadOnly);
    assert_eq!(wrong(|f, _, i| f.if_(i)), Error::WrongType(Op::BranchConditional));
    assert_eq!(wrong(|f, _, i| f.convert(Op::UConvert, i, Num::I32).map(drop)), Error::WrongType(Op::UConvert));
    assert_eq!(wrong(|f, _, i| f.convert(Op::UConvert, i, Num::I8).map(drop)), Error::Lacks(Capability::Int8));
    assert_eq!(wrong(|f, _, i| f.lane(i, 0).map(drop)), Error::WrongType(Op::CompositeExtract));
    assert_eq!(wrong(|f, _, i| f.vector(&[i; 5]).map(drop)), Error::WrongType(Op::CompositeConstruct));
    assert_eq!(wrong(|f, _, i| f.return_(Some(i))), Error::WrongType(Op::ReturnValue));
    assert_eq!(wrong(|f, _, _| f.constant(Num::I32, 1 << 32).map(drop)), Error::ConstantTooWide);
}

#[test]
fn a_wrong_region_is_an_error() {
    let yes = |f: &mut rok::codegen::spirv::Function<'_>| f.constant(Num::BOOL, 1);
    assert_eq!(wrong(|f, _, _| f.break_()), Error::NotInLoop);
    assert_eq!(wrong(|f, _, _| f.end()), Error::WrongRegion);
    assert_eq!(wrong(|f, _, _| f.else_()), Error::WrongRegion);
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.else_())), Error::WrongRegion);
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.continuing()).and_then(|()| f.continuing())), Error::WrongRegion);
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.continuing()).and_then(|()| f.break_())), Error::NotInLoop);
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.continuing()).and_then(|()| f.return_(None))), Error::NotInLoop);
    assert_eq!(wrong(|f, _, _| f.return_(None).and_then(|()| f.barrier(Fence::Group))), Error::Unreachable);
    // After a loop that nothing leaves.
    assert_eq!(wrong(|f, _, _| f.loop_().and_then(|()| f.end()).and_then(|()| f.return_(None))), Error::Unreachable);
    // A continuing part that never gets to its end.
    let inner = wrong(|f, _, _| {
        f.loop_()?;
        f.continuing()?;
        f.loop_()?;
        f.end()
    });
    assert_eq!(inner, Error::Unreachable);
    // A value from one side of an `if` is unknown after it, and on the other side.
    for other_side in [false, true] {
        let hidden = wrong(|f, _, i| {
            let c = yes(f)?;
            f.if_(c)?;
            let x = f.binary(Op::IAdd, i, i)?;
            if other_side {
                f.else_()?;
            } else {
                f.end()?;
            }
            f.binary(Op::IAdd, x, x).map(drop)
        });
        assert_eq!(hidden, Error::OutOfScope);
    }
}

/// The block after such a condition ended the function, which SPIR-V doesn't allow in a continuing part. Found by
/// `what_the_writer_takes_is_valid`.
#[test]
fn both_sides_of_a_condition_leave_a_loop_in_a_continuing_part() {
    let write = || {
        let mut m = Module::new([]);
        let mut f = m.kernel("nested", [1, 1, 1])?;
        let yes = f.constant(Num::BOOL, 1)?;
        f.loop_()?;
        f.if_(yes)?;
        f.break_()?;
        f.end()?;
        f.continuing()?;
        f.loop_()?;
        f.if_(yes)?;
        f.break_()?;
        f.else_()?;
        f.break_()?;
        f.end()?;
        f.continuing()?;
        Ok::<_, Error>((f.end()?, f.end()?, f.finish()?, m.finish()?).3)
    };
    assert_eq!(validate(&write().expect("a module").words), Ok(()));
}

#[test]
fn a_wrong_declaration_is_an_error() {
    let mut m = Module::new([Capability::Int64]);
    let (bool_, u32_, u64_) = (m.num(Num::BOOL).expect("bool"), m.num(Num::I32).expect("u32"), m.num(Num::I64).expect("u64"));
    assert_eq!(m.num(Num::I16), Err(Error::Lacks(Capability::Int16)));
    assert_eq!(m.num(Num::I32.lanes(5)), Err(Error::NoSuchType));
    assert_eq!(m.num(Num { bits: 24, ..Num::I32 }), Err(Error::NoSuchType));
    assert_eq!(m.buffer(0, 0, bool_, 4, Access::ReadOnly), Err(Error::NoLayout));
    assert_eq!(m.buffer(0, 0, u64_, 4, Access::ReadOnly), Err(Error::NoLayout));
    assert_eq!(m.laid_out(&[(u32_, 0), (u64_, 4)]), Err(Error::NoLayout));
    assert_eq!(m.laid_out(&[(u32_, 0), (u32_, 0)]), Err(Error::NoLayout));
    let laid = m.array(u32_, 4, Some(4)).expect("laid out");
    let plain = m.array(u32_, 4, None).expect("plain");
    assert_ne!(laid, plain);
    assert_eq!(m.workgroup(laid), Err(Error::HasLayout));
    assert_eq!(m.structure(&[u32_, laid]), Err(Error::HasLayout));
    assert_eq!(m.buffer(0, 0, plain, 16, Access::ReadOnly), Err(Error::NoLayout));
    assert_eq!(m.array(u32_, 0, None), Err(Error::Empty));
    assert!(m.buffer(0, 0, laid, 16, Access::ReadOnly).is_ok());
    assert_eq!(m.buffer(0, 0, laid, 16, Access::ReadOnly), Err(Error::Twice));
    assert!(m.push_constants(&[(u32_, 0)]).is_ok());
    assert_eq!(m.push_constants(&[(u32_, 0)]), Err(Error::Twice));
    assert_eq!(m.float_rule(FloatRule::DenormPreserve, 32), Err(Error::Lacks(Capability::DenormPreserve)));
    assert_eq!(m.function(&[plain], None).err(), Some(Error::WrongType(Op::Function)));
    assert_eq!(m.kernel("", [1, 1, 1]).err(), Some(Error::BadName));
    assert_eq!(m.kernel("k", [1, 0, 1]).err(), Some(Error::Empty));
    assert_eq!(m.function(&[], Some(u32_)).expect("a function").finish(), Err(Error::NoReturnValue));
    let mut open = m.kernel("k", [1, 1, 1]).expect("a kernel");
    open.loop_().expect("a loop");
    assert_eq!(open.finish(), Err(Error::Unclosed));
    // Dropped, it left nothing, so there can still be a kernel.
    m.kernel("k", [1, 1, 1]).expect("a kernel").finish().expect("finished");
    assert_eq!(m.kernel("k", [1, 1, 1]).err(), Some(Error::Twice));
    assert!(m.finish().is_ok());
    assert_eq!(Module::new([]).finish(), Err(Error::NoKernel));
}

type Instructions = Vec<Vec<u32>>;

fn split(words: &[u32]) -> Instructions {
    let mut all = vec![words[..5].to_vec()];
    let mut rest = &words[5..];
    while let Some(first) = rest.first() {
        let (one, after) = rest.split_at((first >> 16) as usize);
        all.push(one.to_vec());
        rest = after;
    }
    all
}

/// Where the `n`th instruction of this kind is.
fn find(all: &Instructions, op: Op, n: usize) -> usize {
    let places = all.iter().enumerate().skip(1).filter(|(_, i)| i[0] & 0xffff == op as u32);
    places.map(|(at, _)| at).nth(n).expect("an instruction")
}

/// A mistake put into a kernel: its name, the kernel, and the change.
type Mistake = (&'static str, &'static str, fn(&mut Instructions));

/// Each is refused by our validator and by `spirv-val`.
const MISTAKES: &[Mistake] = &[
    ("a missing capability", "rest", |all| drop(all.remove(find(all, Op::Capability, 3)))),
    ("a missing extension", "rest", |all| drop(all.remove(find(all, Op::Extension, 0)))),
    ("a type declared twice", "add", |all| {
        let at = find(all, Op::TypeFloat, 0);
        let mut twin = all[at].clone();
        twin[1] = all[0][3];
        all[0][3] += 1;
        all.insert(at + 1, twin);
    }),
    ("no stride", "add", |all| drop(all.remove(find(all, Op::Decorate, 0)))),
    ("no offset", "add", |all| drop(all.remove(find(all, Op::MemberDecorate, 0)))),
    ("an offset between two words", "find", |all| {
        let at = find(all, Op::MemberDecorate, 2);
        all[at][4] = 2;
    }),
    ("fields on top of each other", "find", |all| {
        let at = find(all, Op::MemberDecorate, 2);
        all[at][4] = 0;
    }),
    ("no descriptor set", "add", |all| {
        let at = all.iter().position(|i| i[0] & 0xffff == Op::Decorate as u32 && i[2] == 34).expect("a set");
        all.remove(at);
    }),
    ("no block", "add", |all| {
        let at = all.iter().position(|i| i[0] & 0xffff == Op::Decorate as u32 && i[2] == 2).expect("a block");
        all.remove(at);
    }),
    ("an input the kernel doesn't list", "add", |all| {
        let at = find(all, Op::EntryPoint, 0);
        all[at].pop();
        all[at][0] -= 1 << 16;
    }),
    ("a condition without a merge", "add", |all| drop(all.remove(find(all, Op::SelectionMerge, 0)))),
    ("a loop without a merge", "find", |all| drop(all.remove(find(all, Op::LoopMerge, 0)))),
    ("a way back from the middle of a loop", "find", |all| {
        // The first `break` goes to the loop's start.
        let (start, leave) = (all[find(all, Op::Label, 1)][1], find(all, Op::Branch, 2));
        all[leave][1] = start;
    }),
    ("a branch into another region", "sum", |all| {
        // The end of the first `if`'s first side goes to where the loop's body starts.
        let (inside, leave) = (all[find(all, Op::Label, 5)][1], find(all, Op::Branch, 0));
        all[leave][1] = inside;
    }),
    ("a value from one side of a condition", "sum", |all| {
        // The other side stores what the first side loaded.
        let (from, to) = (find(all, Op::Store, 0), find(all, Op::Store, 1));
        all[to][2] = all[from][2];
    }),
    ("a value before it is made", "add", |all| {
        let (from, to) = (find(all, Op::Load, 3), find(all, Op::AccessChain, 1));
        all[to][4] = all[from][2];
    }),
    ("a float added as an int", "add", |all| {
        let at = find(all, Op::FAdd, 0);
        all[at][0] = 5 << 16 | Op::IAdd as u32;
    }),
    ("a comparison that gives no bool", "add", |all| {
        let (float, at) = (all[find(all, Op::TypeFloat, 0)][1], find(all, Op::ULessThan, 0));
        all[at][1] = float;
    }),
    ("a write to push constants", "add", |all| {
        let (from, to) = (all[find(all, Op::AccessChain, 0)][2], find(all, Op::Store, 0));
        all[to] = vec![3 << 16 | Op::Store as u32, from, all[find(all, Op::Load, 1)][2]];
    }),
    ("a function that calls itself", "rest", |all| {
        let (this, at) = (all[find(all, Op::Function, 0)][2], find(all, Op::FMul, 0));
        let (ty, id) = (all[at][1], all[at][2]);
        let (a, b) = (all[at][3], all[at][4]);
        all[at] = vec![6 << 16 | Op::FunctionCall as u32, ty, id, this, a, b];
    }),
    ("a block that doesn't end", "add", |all| drop(all.remove(find(all, Op::Return, 0)))),
    ("a variable after other code", "find", |all| {
        let from = find(all, Op::Variable, 4);
        let variable = all.remove(from);
        all.insert(from + 1, variable);
    }),
    ("a barrier for the whole device", "sum", |all| {
        // Its execution scope is the constant 1.
        let u32_ = all[find(all, Op::TypeInt, 0)][1];
        let one = all.iter().find(|i| i[0] & 0xffff == Op::Constant as u32 && i[1] == u32_ && i[3] == 1).expect("1")[2];
        let at = find(all, Op::ControlBarrier, 0);
        all[at][1] = one;
    }),
];

fn mistaken(kernel: &str, change: fn(&mut Instructions)) -> Vec<u32> {
    let mut all = split(&module(kernel).words);
    change(&mut all);
    all.concat()
}

#[test]
fn a_mistake_is_found() {
    let mut out = String::new();
    for (name, kernel, change) in MISTAKES {
        let words = mistaken(kernel, *change);
        assert_ne!(words, module(kernel).words, "{name}: nothing changed");
        let error = validate(&words).expect_err(name);
        writeln!(out, "{name}: {}", error.what).expect("a string");
    }
    assert_same("mistakes.txt", &out);
}

/// Numbers that look random, the same in every run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
        usize::try_from(self.0 >> 33).expect("31 bits") % n
    }

    fn pick(&mut self, all: &[Value]) -> Value {
        all[self.below(all.len())]
    }
}

/// A module made by random calls, most of them wrong, and how many the writer took. `None`: a region that can't be closed,
/// because a loop's continuing part can't reach its end.
#[expect(clippy::many_single_char_names, reason = "a module, its function and operands")]
fn random(seed: u64) -> Option<(Spirv, usize)> {
    const OPS: [Op; 14] = [
        Op::IAdd,
        Op::ShiftLeftLogical,
        Op::UDiv,
        Op::FAdd,
        Op::FMul,
        Op::SLessThan,
        Op::IEqual,
        Op::FOrdLessThan,
        Op::FUnordNotEqual,
        Op::LogicalAnd,
        Op::LogicalNotEqual,
        Op::ConvertUToF,
        Op::Bitcast,
        Op::Select,
    ];
    let mut random = Random(seed);
    let mut m = Module::new([Capability::Int64]);
    let nums = [Num::I32, Num::F32, Num::BOOL, Num::I64, Num::F32.lanes(3)];
    let types = nums.map(|num| m.num(num).expect("a type"));
    let buffer = m.buffer(0, 0, types[0], 4, Access::ReadWrite).expect("a buffer");
    let mut values = vec![buffer, m.buffer(0, 1, types[1], 4, Access::ReadOnly).expect("a buffer")];
    let mut taken = 0;
    let mut f = m.kernel("random", [8, 1, 1]).expect("a kernel");
    values.extend(
        [(Num::I32, 3), (Num::BOOL, 1), (Num::BOOL, 0), (Num::F32, 0)].map(|(num, bits)| f.constant(num, bits).expect("a constant")),
    );
    values.extend(types.map(|ty| f.local(ty).expect("a local")));
    let yes = values[3];
    let mut depth = 0usize;
    for _ in 0..200 {
        let (a, b, c) = (random.pick(&values), random.pick(&values), random.pick(&values));
        let made = match random.below(20) {
            0..=2 => f.load(a),
            3..=5 => f.binary(OPS[random.below(OPS.len())], a, b),
            6 => f.access(a, &[Step::Field(0), Step::Index(b)]),
            7 => f.select(a, b, c),
            8 => f.convert(OPS[random.below(OPS.len())], a, nums[random.below(nums.len())]),
            9 => f.builtin(BuiltIn::GlobalInvocationId),
            10 => f.lane(a, 1),
            11 => f.vector(&[a, b, c]),
            other => {
                let mut done = match other {
                    12 | 13 => f.store(a, b),
                    14 if depth < 6 => f.if_(a).inspect(|()| depth += 1),
                    15 => f.else_(),
                    16 if depth < 6 => f.loop_().inspect(|()| depth += 1),
                    17 if depth > 0 => match random.below(8) {
                        0 => f.return_(None),
                        1..=3 => f.continue_(),
                        _ => f.break_(),
                    },
                    18 => {
                        // A way out first: a loop that nothing leaves would end it all.
                        if f.if_(yes).is_ok() {
                            let _ = f.break_();
                            f.end().expect("closed");
                        }
                        f.continuing()
                    }
                    19 => Err(Error::Unreachable),
                    _ => Err(Error::WrongRegion),
                };
                // Nothing can run here: go on after the region, or on the other side of a condition.
                if done == Err(Error::Unreachable) && depth > 0 {
                    let _ = f.break_();
                    done = if random.below(2) == 0 { f.else_() } else { Err(Error::WrongRegion) };
                    if done.is_err() {
                        done = f.end().inspect(|()| depth -= 1);
                    }
                }
                taken += usize::from(done.is_ok());
                continue;
            }
        };
        if let Ok(value) = made {
            values.push(value);
            taken += 1;
        }
    }
    for _ in 0..depth {
        f.end().ok()?;
    }
    f.finish().expect("finished");
    Some((m.finish().expect("a module"), taken))
}

#[test]
fn what_the_writer_takes_is_valid() {
    let (mut taken, mut modules) = (0, 0);
    for seed in 0..1500 {
        let Some((module, calls)) = random(seed) else { continue };
        assert_eq!(validate(&module.words), Ok(()), "seed {seed}");
        taken += calls;
        modules += 1;
    }
    assert!(modules > 900 && taken > modules * 20, "{modules} modules of {taken} calls");
}

fn whole() -> Vec<Instructions> {
    kernels::ALL.iter().map(|(_, write)| split(&write().expect("a module").words)).collect()
}

/// A kernel with one word changed, or one instruction gone, doubled or moved.
fn damaged(random: &mut Random, whole: &[Instructions]) -> Vec<u32> {
    let mut all = whole[random.below(whole.len())].clone();
    let bound = all[0][3] as usize;
    let at = 1 + random.below(all.len() - 1);
    match random.below(6) {
        0 => drop(all.remove(at)),
        1 => all.insert(at, all[at].clone()),
        2 => {
            let to = 1 + random.below(all.len() - 1);
            all.swap(at, to);
        }
        _ => {
            let word = random.below(all[at].len());
            // Often another id, sometimes anything.
            all[at][word] = match random.below(4) {
                0 => all[at][word] ^ 1 << random.below(32),
                1 => u32::try_from(random.below(70)).expect("small"),
                _ => u32::try_from(random.below(bound)).expect("an id"),
            };
        }
    }
    all.concat()
}

#[test]
fn damage_never_stops_the_reader() {
    let mut random = Random(47);
    let whole = whole();
    let mut refused = 0;
    for _ in 0..20_000 {
        let words = damaged(&mut random, &whole);
        refused += usize::from(validate(&words).is_err());
        let _ = text(&words);
    }
    assert!(refused > 10_000, "{refused}");
    let words = module("find").words;
    for len in 0..words.len() {
        assert!(validate(&words[..len]).is_err(), "cut at {len}");
    }
}

/// A line for each module and each mistake: what `spirv-val` has to say, and of which bytes.
fn verdicts() -> Vec<(String, bool, Vec<u32>)> {
    let kernels = kernels::ALL.iter().map(|(name, write)| ((*name).to_owned(), true, write().expect("a module").words));
    let mistakes = MISTAKES.iter().map(|(name, kernel, change)| (format!("{kernel}, {name}"), false, mistaken(kernel, *change)));
    kernels.chain(mistakes).collect()
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// `verdicts.txt` was checked by the test below. This says that these are still the bytes it checked.
#[test]
fn spirv_val_has_seen_these_bytes() {
    let mut out = String::new();
    for (name, is_valid, words) in verdicts() {
        let hash = Sha256::digest(bytes(&words)).first_chunk().map_or(0, |start| u128::from_be_bytes(*start));
        writeln!(out, "{hash:032x} {} {name}", if is_valid { "valid  " } else { "invalid" }).expect("a string");
    }
    assert_same("verdicts.txt", &out);
}

#[test]
#[ignore = "needs spirv-val, which nothing here installs: docs/spirv.md"]
fn spirv_val_agrees() {
    let tool = env::var_os("ROK_SPIRV_VAL").expect("ROK_SPIRV_VAL: the path of spirv-val");
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let says_valid = |name: &str, words: &[u32]| {
        let file = folder.join(name);
        fs::write(&file, bytes(words)).expect("write a module");
        let out = Command::new(&tool).args(["--target-env", "vulkan1.1"]).arg(&file).output().expect("run spirv-val");
        (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout))
    };
    for (name, is_valid, words) in verdicts() {
        let (says, why) = says_valid(&format!("{}.spv", name.replace([' ', ',', '\''], "_")), &words);
        assert_eq!(says, is_valid, "{name}: {why}");
    }
    for (seed, (module, _)) in (0..1500).filter_map(|seed| Some((seed, random(seed)?))) {
        let (says, why) = says_valid("random.spv", &module.words);
        assert!(says, "seed {seed}: {why}");
    }
    // What our validator accepts, spirv-val does too.
    let mut random = Random(4747);
    let whole = whole();
    let mut accepted = 0;
    let mut wrong = Vec::new();
    for _ in 0..50_000 {
        let words = damaged(&mut random, &whole);
        if validate(&words).is_ok() && whole.iter().all(|kernel| kernel.concat() != words) {
            accepted += 1;
            let (says, why) = says_valid("damaged.spv", &words);
            if !says {
                fs::write(folder.join(format!("wrong-{}.spv", wrong.len())), bytes(&words)).expect("write a module");
                wrong.push(why);
            }
        }
    }
    assert!(wrong.is_empty(), "{} of {accepted} damaged modules: {wrong:#?}", wrong.len());
    assert!(accepted > 100, "{accepted}");
    println!("{accepted} damaged modules that both accept");
}
