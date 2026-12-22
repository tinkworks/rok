// Measures what checks cost in GPU kernels, and what it takes to compile and start one (docs/gpu.md, #42, #43, #46).
// Not part of rok: neither its crate nor its CI builds this. In Swift, since that calls Metal without `unsafe` or a
// dependency. The kernels are Metal's, by hand: rok can't write any yet.
//
//     cd spike/gpu && mkdir -p build && swiftc -O -swift-version 5 main.swift -o build/gpu
//     build/gpu checks|range|bits|faults|start|compile
import Foundation
import Metal

struct Args {
    var n: Int64 = 0
    var length: Int64 = 0
    var entries: Int64 = 0
    var a: Float = 0
    var refuse: Int32 = 0
}

struct Form {
    let name: String
    /// The types of numbers and of positions in bits, and CHECK: kernels.metal says what they mean.
    let bits: (Int, Int)
    let check: Int
    var item = false
    var refuse = false
    var stops = false
    var strict = true
    /// As text and not as `preprocessorMacros`: a dictionary's order changes, and the system's cache then misses.
    var macros: String {
        """
        #define NUM \(bits.0 == 64 ? "long" : "int")
        #define IDX \(bits.1 == 64 ? "long" : "int")
        #define UIDX \(bits.1 == 64 ? "ulong" : "uint")
        #define CHECK \(check)
        #define ITEM \(item ? 1 : 0)
        #define STOPS \(stops ? 1 : 0)

        """
    }
}

let bare = Form(name: "32 bits, no check", bits: (32, 32), check: 0)
let noted = Form(name: "32 bits, nearest", bits: (32, 32), check: 2)
let perItem = Form(name: "once in each item", bits: (64, 64), check: 2, item: true)
let dev = Form(name: "dev build: 64 bits, branch, overflow", bits: (64, 64), check: 1, stops: true)
// The rows of the tables, in order. "Nearest" and "zero" are noted at the item's end, "branch" at once.
let forms = [
    bare,
    noted,
    Form(name: "32 bits, zero", bits: (32, 32), check: 3),
    Form(name: "32 bits, branch", bits: (32, 32), check: 1),
    Form(name: "parts in 32 bits, nearest", bits: (32, 64), check: 2),
    Form(name: "64 bits, no check", bits: (64, 64), check: 0),
    Form(name: "64 bits, nearest", bits: (64, 64), check: 2),
    Form(name: "64 bits, zero", bits: (64, 64), check: 3),
    Form(name: "64 bits, branch", bits: (64, 64), check: 1),
    perItem,
    Form(name: "refused by every item, 32 bits", bits: (32, 32), check: 2, item: true, refuse: true),
    Form(name: "refused by every item, 64 bits", bits: (64, 64), check: 2, item: true, refuse: true),
    Form(name: "refused by every item, 32 bits, zero", bits: (32, 32), check: 3, item: true, refuse: true),
    Form(name: "refused by every item, 64 bits, zero", bits: (64, 64), check: 3, item: true, refuse: true),
    dev,
    Form(name: "32 bits, no check, Metal's own maths", bits: (32, 32), check: 0, strict: false),
]

func fail(_ why: String) -> Never {
    FileHandle.standardError.write(Data((why + "\n").utf8))
    exit(1)
}

guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else { fail("no GPU") }
let folder = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
guard let kernels = try? String(contentsOf: folder.appendingPathComponent("kernels.metal"), encoding: .utf8) else {
    fail("no kernels.metal beside main.swift")
}

/// Metal's "safe" maths still lets `a * b + c` become one operation within a statement, so that is switched off too.
func library(_ source: String, _ form: Form, strict: Bool = true, fuse: Bool = false) throws -> MTLLibrary {
    let options = MTLCompileOptions()
    options.mathMode = strict ? .safe : .fast
    options.mathFloatingPointFunctions = strict ? .precise : .fast
    let first = strict && !fuse ? "#pragma STDC FP_CONTRACT OFF\n" : ""
    return try device.makeLibrary(source: first + form.macros + source, options: options)
}

func pipeline(_ library: MTLLibrary, _ name: String) throws -> MTLComputePipelineState {
    guard let function = library.makeFunction(name: name) else { fail("no kernel \(name)") }
    return try device.makeComputePipelineState(function: function)
}

struct Random {
    var state: UInt64
    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }
    mutating func float() -> Float { Float(Int64(bitPattern: next()) >> 40) / Float(1 << 23) }
}

func buffer<T>(_ values: [T]) -> MTLBuffer {
    values.withUnsafeBytes { device.makeBuffer(bytes: $0.baseAddress!, length: $0.count, options: .storageModeShared)! }
}
func empty(_ bytes: Int) -> MTLBuffer { device.makeBuffer(length: bytes, options: .storageModeShared)! }
func floats(_ b: MTLBuffer, _ n: Int) -> UnsafeMutablePointer<Float> { b.contents().bindMemory(to: Float.self, capacity: n) }

let faults = empty(8 * 4)
func clearFaults() { memset(faults.contents(), 0xFF, 32) }
func fault() -> (check: Int, item: UInt32)? {
    let all = faults.contents().bindMemory(to: UInt32.self, capacity: 8)
    guard let first = (0..<8).min(by: { all[$0] < all[$1] }), all[first] != .max else { return nil }
    return (first, all[first])
}

struct Work {
    let kernel: String
    var buffers: [Int: MTLBuffer]
    var args: Args
    /// Items, or groups of `group` if there is one.
    let grid: MTLSize
    var group: MTLSize?
}

func encode(_ e: MTLComputeCommandEncoder, _ p: MTLComputePipelineState, _ w: Work) {
    e.setComputePipelineState(p)
    for (slot, b) in w.buffers { e.setBuffer(b, offset: 0, index: slot) }
    var args = w.args
    e.setBytes(&args, length: MemoryLayout<Args>.stride, index: 3)
    e.setBuffer(faults, offset: 0, index: 4)
    if let group = w.group {
        e.dispatchThreadgroups(w.grid, threadsPerThreadgroup: group)
    } else {
        let width = p.threadExecutionWidth
        let group = w.grid.height > 1 ? MTLSize(width: width, height: 8, depth: 1) : MTLSize(width: width * 8, height: 1, depth: 1)
        e.dispatchThreads(w.grid, threadsPerThreadgroup: group)
    }
}

/// Microseconds on the GPU, by its own clock.
@discardableResult
func run(_ p: MTLComputePipelineState, _ w: Work) -> Double {
    let c = queue.makeCommandBuffer()!
    let e = c.makeComputeCommandEncoder()!
    encode(e, p, w)
    e.endEncoding()
    c.commit()
    c.waitUntilCompleted()
    if let error = c.error { fail("\(w.kernel): \(error)") }
    return (c.gpuEndTime - c.gpuStartTime) * 1e6
}

func median(_ xs: [Double]) -> Double { xs.sorted()[xs.count / 2] }
func text(_ x: Double) -> String { x < 10 ? String(format: "%.2f", x) : String(format: "%.0f", x) }
func pad(_ s: String, _ n: Int) -> String { s.padding(toLength: n, withPad: " ", startingAt: 0) }
func now() -> Double { Double(DispatchTime.now().uptimeNanoseconds) / 1000 }
func load() -> String {
    var l = [0.0, 0.0, 0.0]
    getloadavg(&l, 3)
    return String(format: "load %.0f", l[0])
}

func matrix(_ n: Int, _ kernel: String, _ seed: UInt64) -> Work {
    var r = Random(state: seed)
    let a = (0..<n * n).map { _ in r.float() }, b = (0..<n * n).map { _ in r.float() }
    let grid: MTLSize, group: MTLSize?
    switch kernel {
    case "multiply": (grid, group) = (MTLSize(width: n * n, height: 1, depth: 1), nil)
    case "multiply_tiles": (grid, group) = (MTLSize(width: n / 4, height: n / 4, depth: 1), nil)
    default: (grid, group) = (MTLSize(width: n / 16, height: n / 16, depth: 1), MTLSize(width: 32, height: 1, depth: 1))
    }
    return Work(kernel: kernel, buffers: [0: buffer(a), 1: buffer(b), 2: empty(n * n * 4)],
                args: Args(n: Int64(n), length: Int64(n * n)), grid: grid, group: group)
}

func sparse(rows: Int, each: Int) -> Work {
    var r = Random(state: 5)
    let count = rows * each
    return Work(kernel: "sparse",
                buffers: [0: buffer((0..<rows).map { _ in r.float() }), 1: buffer((0..<count).map { _ in r.float() }),
                          2: empty(rows * 4), 5: buffer((0..<count).map { _ in UInt32(r.next() % UInt64(rows)) }),
                          6: buffer((0...rows).map { UInt32($0 * each) })],
                args: Args(length: Int64(rows), entries: Int64(count)), grid: MTLSize(width: rows, height: 1, depth: 1))
}

func checks() throws {
    var r = Random(state: 1)
    let long = 1 << 22, side = 1536
    let works = [
        matrix(512, "multiply", 2), matrix(1024, "multiply_tiles", 3), matrix(1024, "multiply_simd", 3),
        Work(kernel: "saxpy", buffers: [0: buffer((0..<long).map { _ in r.float() }), 1: buffer((0..<long).map { _ in r.float() })],
             args: Args(length: Int64(long), a: 1e-3), grid: MTLSize(width: long, height: 1, depth: 1)),
        sparse(rows: 1 << 18, each: 16),
        Work(kernel: "blur", buffers: [0: buffer((0..<side * side).map { _ in r.float() }), 1: empty(side * side * 4)],
             args: Args(n: Int64(side), length: Int64(side * side)), grid: MTLSize(width: side * side, height: 1, depth: 1)),
    ]
    let libraries = try forms.map { try library(kernels, $0, strict: $0.strict) }
    print("GPU µs, median (lowest) of 40, and against the first row. Forms take turns. \(device.name), \(load())")
    for w in works {
        let pipelines = try libraries.map { try pipeline($0, w.kernel) }
        var times = forms.map { _ in [Double]() }
        let result = w.kernel == "saxpy" ? nil : w.kernel == "blur" ? w.buffers[1] : w.buffers[2]
        let expected = empty(result?.length ?? 4)
        for round in 0..<44 {
            for k in forms.indices {
                let i = (k + round) % forms.count   // so that no form always follows the same one
                clearFaults()
                var w = w
                w.args.refuse = forms[i].refuse ? 1 : 0
                let t = run(pipelines[i], w)
                if let f = fault() { fail("\(w.kernel), \(forms[i].name): check \(f.check) failed at item \(f.item)") }
                if round == 0, let out = result {   // `saxpy` adds to its own result, so it isn't compared
                    let same = memcmp(out.contents(), expected.contents(), out.length) == 0
                    if k == 0 { memcpy(expected.contents(), out.contents(), out.length) }
                    else if !same && forms[i].strict { fail("\(w.kernel), \(forms[i].name): another answer") }
                }
                if round >= 4 { times[i].append(t) }
            }
        }
        print("\n\(w.kernel) \(w.args.n) \(w.args.length)")
        for (i, f) in forms.enumerated() {
            let ratio = median(times[i]) / median(times[0]), low = times[i].min()! / times[0].min()!
            print("  \(pad(f.name, 36)) \(pad(text(median(times[i])) + " (" + text(times[i].min()!) + ")", 16)) "
                + String(format: "%.2f (%.2f)", ratio, low))
        }
    }
    // What has no answer: as it is, with a number put in place, and noted too.
    let n = 1 << 21
    print("\n16 in a row, as it is, guarded, guarded and noted")
    for bits in [32, 64] {
        let forms = [0, 1, 2].map { Form(name: "", bits: (bits, bits), check: $0) }
        func ints(_ make: () -> Int64) -> MTLBuffer {
            bits == 64 ? buffer((0..<n).map { _ in make() }) : buffer((0..<n).map { _ in Int32(truncatingIfNeeded: make()) })
        }
        let any = ints { Int64(bitPattern: r.next()) }, divisors = ints { Int64(bitPattern: r.next() >> 50) | 1 }
        for (kernel, a) in [("divide", any), ("convert", buffer((0..<n).map { _ in r.float() }))] {
            let w = Work(kernel: kernel, buffers: [0: a, 1: divisors, 2: empty(n * 8)], args: Args(), grid: MTLSize(width: n, height: 1, depth: 1))
            let ps = try forms.map { try pipeline(library(kernels, $0), kernel) }
            var times = ps.map { _ in [Double]() }
            clearFaults()
            for round in 0..<44 { for i in ps.indices { let t = run(ps[i], w); if round >= 4 { times[i].append(t) } } }
            if fault() != nil { fail("\(kernel): noted without a reason") }
            print("  \(kernel), \(bits) bits: " + times.map { "\(text(median($0))) (\(text($0.min()!)))" }.joined(separator: ", ") + " µs")
        }
    }
}

/// The lowest and highest value that a number in a kernel can have, worked out on the CPU. `fits` stays true while every
/// one of them on the way is an `Int32`. This is what rok's compiler would write as a function of its own.
struct Range {
    var low: Int64, high: Int64
    var fits = true
    init(_ low: Int64, _ high: Int64, _ fits: Bool = true) {
        (self.low, self.high) = (low, high)
        self.fits = fits && low >= Int64(Int32.min) && high <= Int64(Int32.max) && low <= high
    }
    init(_ x: Int64) { self.init(x, x) }
    // Both sides fit 32 bits or `fits` is false already, so what wraps here is never believed.
    static func + (a: Range, b: Range) -> Range { Range(a.low &+ b.low, a.high &+ b.high, a.fits && b.fits) }
    static func * (a: Range, b: Range) -> Range {
        let all = (a.low &* b.low, a.low &* b.high, a.high &* b.low, a.high &* b.high)
        return Range(min(all.0, all.1, all.2, all.3), max(all.0, all.1, all.2, all.3), a.fits && b.fits)
    }
    /// By one positive number, of something that isn't negative; anything else is refused.
    static func / (a: Range, b: Int64) -> Range { b > 0 && a.low >= 0 ? Range(a.low / b, a.high / b, a.fits) : Range(0, 0, false) }
    static func % (a: Range, b: Int64) -> Range { b > 0 && a.low >= 0 ? Range(0, min(a.high, b - 1), a.fits) : Range(0, 0, false) }
    func clamped(_ low: Int64, _ high: Int64) -> Range { Range(min(max(self.low, low), high), max(min(self.high, high), low), fits) }
    /// `var k = 0; while k < end { …; k += step }`, inside the loop. A loop that never runs has no positions: refused, which is safe.
    static func loop(to end: Int64, step: Int64) -> Range {
        end > 0 && end <= Int64(Int32.max) - step ? Range(0, (end - 1) / step * step) : Range(0, 0, false)
    }
    func inside(_ length: Int64, width: Int64 = 1) -> Bool { fits && low >= 0 && length <= Int64(Int32.max) && high <= length - width }
}

/// Whether each kernel may run without checks and in 32 bits.
func inRange(_ kernel: String, over: Int64, _ args: Args) -> Bool {
    let n = args.n, at = Range(0, over - 1), size = Range(n)
    switch kernel {
    case "saxpy": return at.inside(args.length)
    case "multiply":
        let k = Range.loop(to: n, step: 1)
        return (at / n * size + k).inside(args.length) && (k * size + at % n).inside(args.length)
    case "blur":
        let step = Range(-2, 2)
        return ((at / n + step).clamped(0, n &- 1) * size + (at % n + step).clamped(0, n &- 1)).inside(args.length)
    case "multiply_tiles":
        let k = Range.loop(to: n, step: 4), r = Range(0, 3), row = at / (n / 4) * Range(4) + r, column = at % (n / 4) * Range(4)
        return (row * size + k).inside(args.length, width: 4) && ((k + r) * size + column).inside(args.length, width: 4)
            && (row * size + column).inside(args.length, width: 4)
    case "multiply_simd":
        let k = Range.loop(to: n, step: 8), part = Range(0, 8), i = at / (n / 16) * Range(16) + part, j = at % (n / 16) * Range(16) + part
        let span = n &* 7 &+ 8
        return (i * size + k).inside(args.length, width: span) && (k * size + j).inside(args.length, width: span)
            && (i * size + j).inside(args.length, width: span)
    default: return false
    }
}

/// Every position that an item asks for, by running its loops.
func positions(_ kernel: String, _ item: Int64, _ n: Int64, _ each: (Int64) -> Void) {
    switch kernel {
    case "saxpy": each(item)
    case "multiply": for k in 0..<n { each(item / n * n + k); each(k * n + item % n) }
    case "blur":
        for dy in Int64(-2)...2 { for dx in Int64(-2)...2 { each(min(max(item / n + dy, 0), n - 1) * n + min(max(item % n + dx, 0), n - 1)) } }
    case "multiply_tiles":
        let i = item / (n / 4) * 4, j = item % (n / 4) * 4
        for r in Int64(0)..<4 { for w in Int64(0)..<4 {
            each((i + r) * n + j + w)
            for k in stride(from: 0, to: n, by: 4) { each((i + r) * n + k + w); each((k + r) * n + j + w) }
        } }
    default:
        let i = item / (n / 16) * 16, j = item % (n / 16) * 16
        for r in Int64(0)..<16 { for w in Int64(0)..<16 {
            each((i + r) * n + j + w)
            for k in stride(from: 0, to: n, by: 8) { if w < 8 { each((i + r) * n + k + w) }; if r < 8 { each((k + r) * n + j + w) } }
        } }
    }
}

/// The CPU's part of the check: whether it is right, and what it takes.
func range() {
    for (kernel, side) in [("saxpy", 1), ("multiply", 1), ("blur", 1), ("multiply_tiles", 4), ("multiply_simd", 16)] {
        var said = 0, right = 0, tried = 0
        for n in Int64(1)...40 where n >= side {
            let whole = kernel == "saxpy" ? n : (n / Int64(side)) * (n / Int64(side))
            for over in [1, whole - 1, whole, whole + 1] where over > 0 {
                var low = Int64.max, high = Int64.min
                for item in 0..<over { positions(kernel, item, n) { low = min(low, $0); high = max(high, $0) } }
                for length in Set([0, 1, n, n * n - 1, n * n, n * n + n, high, high + 1]) {
                    let yes = inRange(kernel, over: over, Args(n: n, length: length)), truth = low >= 0 && high < length
                    if yes && !truth { fail("\(kernel): n \(n), over \(over), length \(length): said to be right, and isn't") }
                    tried += 1
                    said += yes ? 1 : 0
                    right += truth ? 1 : 0
                }
            }
        }
        // Too large for 32 bits, and numbers that no kernel should be given.
        for n in [Int64(46_341), 1 << 31, 1 << 40, .max, 0, -1, .min] {
            if inRange(kernel, over: 100, Args(n: n, length: .max)) { fail("\(kernel): n \(n) said to fit 32 bits") }
        }
        let count = 1_000_000
        var best = Double.infinity, yes = 0
        for _ in 0..<9 {
            let t = now()
            for i in 0..<count {
                let n = Int64(1024 + (i & 63) * 16), over = kernel == "saxpy" ? n * n : (n / Int64(side)) * (n / Int64(side))
                yes += inRange(kernel, over: over, Args(n: n, length: n * n)) ? 1 : 0
            }
            best = min(best, (now() - t) * 1000 / Double(count))
        }
        if yes != 9 * count { fail("\(kernel): refused what is right") }
        print("\(pad(kernel, 15)) \(text(best)) ns. \(tried) small cases: right in \(right), the check says so in \(said), never wrongly")
    }
}

/// Counts the elements that differ. Two NaNs are equal.
func differ(_ a: UnsafeMutablePointer<Float>, _ b: UnsafeMutablePointer<Float>, _ n: Int) -> Int {
    (0..<n).reduce(0) { $0 + (a[$1].bitPattern == b[$1].bitPattern || (a[$1].isNaN && b[$1].isNaN) ? 0 : 1) }
}

func bits() throws {
    // Operations, on random bits: every size of number, infinities and NaNs too.
    var r = Random(state: 9)
    let n = 1 << 22, c = Float(0.7)
    let a = (0..<n).map { _ in Float(bitPattern: UInt32(truncatingIfNeeded: r.next())) }
    let b = (0..<n).map { _ in Float(bitPattern: UInt32(truncatingIfNeeded: r.next())) }
    // The second set has ordinary sizes, where `x * y + c` and the fused form differ.
    let a2 = (0..<n).map { _ in r.float() }, b2 = (0..<n).map { _ in r.float() }
    let names = ["x + y", "x * y", "x / y", "sqrt(x)", "x * y + c", "fma(x, y, c)"]
    for (label, strict, fuse) in [("safe, never fused", true, false), ("safe", true, true), ("Metal's default", false, true)] {
        let p = try pipeline(library(kernels, bare, strict: strict, fuse: fuse), "operations")
        for (set, x, y) in [("any bits", a, b), ("-1 to 1", a2, b2)] {
            let out = empty(6 * n * 4)
            run(p, Work(kernel: "operations", buffers: [0: buffer(x), 1: buffer(y), 2: out],
                        args: Args(length: Int64(n), a: c), grid: MTLSize(width: n, height: 1, depth: 1)))
            let got = floats(out, 6 * n)
            var wrong = [Int](repeating: 0, count: 6), tiny = wrong
            for i in 0..<n {
                let (u, v) = (x[i], y[i])
                let want = [u + v, u * v, u / v, u.squareRoot(), u * v + c, c.addingProduct(u, v)]
                for k in 0..<6 where want[k].bitPattern != got[k * n + i].bitPattern && !(want[k].isNaN && got[k * n + i].isNaN) {
                    let small = u.isSubnormal || (k != 3 && v.isSubnormal) || want[k].isSubnormal || (k == 4 && (u * v).isSubnormal)
                    if small { tiny[k] += 1 } else { wrong[k] += 1 }
                }
            }
            print("\(pad(label, 18)) \(pad(set, 9)) " + (0..<6).map { "\(names[$0]): \(wrong[$0]) + \(tiny[$0])" }.joined(separator: "  "))
        }
    }
    print("of \(n): wrong bits with ordinary numbers + with a subnormal one\n")

    // Matrices: on the CPU each element is a chain of fused operations in the order of k.
    for (kernel, m) in [("multiply", 512), ("multiply_tiles", 512), ("multiply_simd", 512)] {
        let w = matrix(m, kernel, 4)
        let x = floats(w.buffers[0]!, m * m), y = floats(w.buffers[1]!, m * m)
        let want = UnsafeMutablePointer<Float>.allocate(capacity: m * m)
        want.initialize(repeating: 0, count: m * m)
        for i in 0..<m { for k in 0..<m {
            let v = x[i * m + k]
            for j in 0..<m { want[i * m + j] = want[i * m + j].addingProduct(v, y[k * m + j]) }
        } }
        for f in [bare, noted, perItem, dev] {
            run(try pipeline(library(kernels, f), kernel), w)
            print("\(kernel) \(m), \(f.name): \(differ(floats(w.buffers[2]!, m * m), want, m * m)) of \(m * m) differ from the CPU")
        }
        run(try pipeline(library(kernels, bare, strict: false), kernel), w)
        print("\(kernel) \(m), Metal's default maths: \(differ(floats(w.buffers[2]!, m * m), want, m * m)) differ")
        want.deallocate()
    }

    // `dot` as docs/numbers.md defines it.
    let blocks = n / 2048
    let w = Work(kernel: "dot_blocks", buffers: [0: buffer(a2), 1: buffer(b2), 2: empty(blocks * 4)], args: Args(),
                 grid: MTLSize(width: blocks, height: 1, depth: 1))
    let p = try pipeline(library(kernels, bare), "dot_blocks")
    let t = (0..<30).map { _ in run(p, w) }
    func pairs(_ s: [Float]) -> Float {
        var s = s
        while s.count > 1 { s = stride(from: 0, to: s.count, by: 2).map { $0 + 1 < s.count ? s[$0] + s[$0 + 1] : s[$0] } }
        return s[0] + 0
    }
    let gpu = pairs(Array(UnsafeBufferPointer(start: floats(w.buffers[2]!, blocks), count: blocks)))
    let cpu = pairs((0..<blocks).map { block in
        var s = [Float](repeating: 0, count: 32)
        for i in 0..<2048 { s[i % 32] = s[i % 32].addingProduct(a2[block * 2048 + i], b2[block * 2048 + i]) }
        var half = 16
        while half > 0 { for j in 0..<half { s[j] += s[j + half] }; half /= 2 }
        return s[0]
    })
    print("\ndot of \(n): GPU \(gpu), CPU \(cpu), same bits: \(gpu.bitPattern == cpu.bitPattern), \(text(median(t))) µs on the GPU")
}

func faultsFound() throws {
    // A column that is out of bounds in rows 70,000 and 200,001.
    let w = sparse(rows: 1 << 18, each: 16)
    let columns = w.buffers[5]!.contents().bindMemory(to: UInt32.self, capacity: 16 << 18)
    columns[70_000 * 16 + 3] = 1 << 18
    columns[200_001 * 16] = .max
    var short = matrix(256, "multiply", 6)
    short.args.length -= 1   // the last column of the last row: item 255 is the first to want it, from the second matrix
    let checked = forms.filter { $0.check > 0 }
    for (w, want) in [(w, (4, 70_000)), (short, (1, 255))] {
        for f in checked {
            let p = try pipeline(library(kernels, f), w.kernel)
            for _ in 0..<20 {
                clearFaults()
                run(p, w)
                guard let found = fault(), (found.check, Int(found.item)) == want else { fail("\(w.kernel), \(f.name): \(String(describing: fault()))") }
            }
        }
        print("\(w.kernel): check \(want.0) at item \(want.1), in 20 runs of each of \(checked.count) forms")
    }
    // Two buffers put side by side in one heap: does a write past the end of the first reach the second?
    let d = MTLHeapDescriptor()
    d.size = 1 << 16
    d.storageMode = .shared
    d.type = .placement
    let heap = device.makeHeap(descriptor: d)!
    let mine = heap.makeBuffer(length: 1 << 14, options: .storageModeShared, offset: 0)!
    let other = heap.makeBuffer(length: 1 << 14, options: .storageModeShared, offset: 1 << 14)!
    let read = empty(4)
    for f in [bare] + checked {
        let p = try pipeline(library(kernels, f), "stray")
        for length in [Int64(4096), 0] where length > 0 || f.check > 0 {   // an empty slice has one spare element, here 0
            floats(mine, 1)[0] = 0
            floats(other, 1)[0] = 1
            clearFaults()
            run(p, Work(kernel: "stray", buffers: [1: mine, 2: read], args: Args(n: 4096, length: length), grid: MTLSize(width: 1, height: 1, depth: 1)))
            let changed = floats(other, 1)[0] != 1 || floats(mine, 1)[0] != 0
            if f.check > 0 && (changed || fault() == nil || floats(read, 1)[0] != 0) { fail("\(f.name), length \(length): not caught") }
            if f.check == 0 { print("\(f.name): a write past the end changed the next buffer: \(changed), noted: \(fault() != nil)") }
        }
    }
    print("each of the \(checked.count) forms with checks catches it, for an empty slice too")
}

func start() throws {
    let p = try pipeline(library(kernels, bare), "saxpy")
    let w = Work(kernel: "saxpy", buffers: [0: empty(4096), 1: empty(4096)], args: Args(length: 32), grid: MTLSize(width: 32, height: 1, depth: 1))
    for count in [1, 10, 100, 1000] {
        var wall = [Double](), encodeOnly = [Double]()
        for _ in 0..<50 {
            let t = now()
            let c = queue.makeCommandBuffer()!
            let e = c.makeComputeCommandEncoder()!
            for _ in 0..<count { encode(e, p, w) }
            e.endEncoding()
            encodeOnly.append(now() - t)
            c.commit()
            c.waitUntilCompleted()
            wall.append(now() - t)
        }
        print("\(count) tiny kernels in one pass: \(text(median(wall))) µs in all, of which writing it down \(text(median(encodeOnly)))")
    }
    // A copy of a buffer, which a dev build makes of what a kernel changes, to replay an item.
    let size = 64 << 20, from = empty(size), to = empty(size)
    let t = (0..<20).map { _ -> Double in
        let c = queue.makeCommandBuffer()!
        let b = c.makeBlitCommandEncoder()!
        b.copy(from: from, sourceOffset: 0, to: to, destinationOffset: 0, size: size)
        b.endEncoding()
        c.commit()
        c.waitUntilCompleted()
        return (c.gpuEndTime - c.gpuStartTime) * 1e6
    }
    print("a copy of 64 MiB: \(text(median(t))) µs on the GPU")
}

/// One kernel by itself, as rok would write it, with a number in it that no cache has seen.
func alone(_ kernel: String, _ nonce: Int) -> String {
    let at = kernels.range(of: "kernel void \(kernel)(")!.lowerBound
    let head = kernels[..<kernels.range(of: "kernel void saxpy(")!.lowerBound]
    let end = kernels.range(of: "\n}\n", range: at..<kernels.endIndex)!.upperBound
    let tiles = kernels[kernels.range(of: "static inline float4 four(")!.lowerBound..<kernels.range(of: "// Each item makes 4 by 4")!.lowerBound]
    var body = String(kernels[at..<end])
    let brace = body.range(of: ") {\n")!.upperBound
    body.insert(contentsOf: "    if (args.n == \(nonce)) return;\n", at: brace)
    return head + tiles + body
}

func compile() throws {
    let base = Int(Date().timeIntervalSince1970 * 1000) % 1_000_000_000 * 100
    var nonce = base
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent("rok-gpu-\(base)")
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: folder) }
    let t = now()
    _ = try pipeline(library(alone("saxpy", nonce), bare), "saxpy")
    print("the first kernel of the process: \(text((now() - t) / 1000)) ms. \(load())")
    print("ms, median (lowest) of 15: text to Metal's library, library to machine code, both again from the system's cache, all from a file of rok's own")
    for kernel in ["saxpy", "multiply", "multiply_tiles", "sparse"] {
        for form in [bare, noted, perItem, dev] {
            var front = [Double](), back = [Double](), again = [Double](), archived = [Double]()
            for _ in 0..<15 {
                nonce += 1
                let source = alone(kernel, nonce)
                let t0 = now()
                let l = try library(source, form)
                let t1 = now()
                _ = try pipeline(l, kernel)
                let t2 = now()
                _ = try pipeline(library(source, form), kernel)
                let t3 = now()
                front.append((t1 - t0) / 1000)
                back.append((t2 - t1) / 1000)
                again.append((t3 - t2) / 1000)
                // An archive on disk, as the pipeline cache would keep it.
                let d = MTLComputePipelineDescriptor()
                d.computeFunction = l.makeFunction(name: kernel)
                let file = folder.appendingPathComponent("\(nonce).metalar")
                let archive = try device.makeBinaryArchive(descriptor: MTLBinaryArchiveDescriptor())
                try archive.addComputePipelineFunctions(descriptor: d)
                try archive.serialize(to: file)
                let a = MTLBinaryArchiveDescriptor()
                a.url = file
                let t4 = now()
                // The archive's file also serves as the library that the lookup needs. It works, but Apple doesn't say so.
                d.computeFunction = try device.makeLibrary(URL: file).makeFunction(name: kernel)
                d.binaryArchives = [try device.makeBinaryArchive(descriptor: a)]
                _ = try device.makeComputePipelineState(descriptor: d, options: .failOnBinaryArchiveMiss, reflection: nil)
                archived.append((now() - t4) / 1000)
            }
            func m(_ x: [Double]) -> String { pad(text(median(x)) + " (" + text(x.min()!) + ")", 16) }
            print("\(pad(kernel, 15)) \(pad(form.name, 36)) \(m(front)) \(m(back)) \(m(again)) \(m(archived))")
        }
    }
}

setvbuf(stdout, nil, _IOLBF, 0)
do {
    switch CommandLine.arguments.dropFirst().first {
    case "checks": try checks()
    case "range": range()
    case "bits": try bits()
    case "faults": try faultsFound()
    case "start": try start()
    case "compile": try compile()
    default: fail("usage: gpu checks|range|bits|faults|start|compile")
    }
} catch { fail("\(error)") }
