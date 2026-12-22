struct Body {
    x: i64,
    v: i64,
    m: i64,
}

fn step(b: Body, pull: i64) -> Body {
    let v = (b.v * 31 + pull + b.m) % 1000003;
    Body { x: (b.x + v) % 1000003, v: v, m: b.m }
}

fn main() {
    let mut xs = [1; 64];
    let mut vs = [2; 64];
    let mut ms = [0; 64];
    let mut i = 0;
    let mut mass = 1;
    while i < 64 {
        ms[i] = mass;
        mass += 1;
        i += 1;
    }
    let mut pull = 0;
    let mut round = 0;
    while round < 50000 {
        i = 0;
        while i < 64 {
            pull = (pull + xs[i]) % 1000003;
            i += 1;
        }
        i = 0;
        while i < 64 {
            let b = step(Body { x: xs[i], v: vs[i], m: ms[i] }, pull);
            xs[i] = b.x;
            vs[i] = b.v;
            i += 1;
        }
        round += 1;
    }
    println!("{pull}");
}
