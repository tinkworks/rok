// The sun and four planets under Newton's gravity, in steps of a hundredth of a day. Prints the system's energy
// before and after, with the digits that name each `f64` exactly. bench/nbody.rok is the same program: every
// operation is in the same order, and none is a fused multiply-add.
#[derive(Clone, Copy)]
struct Body {
    x: f64,
    y: f64,
    z: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    mass: f64,
}

fn system() -> [Body; 5] {
    let solar_mass = 39.47841760435743; // 4 * pi * pi
    let year = 365.24;
    let sun = Body { x: 0.0, y: 0.0, z: 0.0, vx: 0.0, vy: 0.0, vz: 0.0, mass: solar_mass };
    let jupiter = Body {
        x: 4.84143144246472090,
        y: -1.16032004402742839,
        z: -0.103622044471123109,
        vx: 0.00166007664274403694 * year,
        vy: 0.00769901118419740425 * year,
        vz: -0.0000690460016972063023 * year,
        mass: 0.000954791938424326609 * solar_mass,
    };
    let saturn = Body {
        x: 8.34336671824457987,
        y: 4.12479856412430479,
        z: -0.403523417114321381,
        vx: -0.00276742510726411831 * year,
        vy: 0.00499852801234917238 * year,
        vz: 0.0000230417297573763929 * year,
        mass: 0.000285885980666130812 * solar_mass,
    };
    let uranus = Body {
        x: 12.8943695621391310,
        y: -15.1111514016986312,
        z: -0.223307578892655734,
        vx: 0.00296460137564761618 * year,
        vy: 0.00237847173959480950 * year,
        vz: -0.0000296589568540237556 * year,
        mass: 0.0000436624404335156298 * solar_mass,
    };
    let neptune = Body {
        x: 15.3796971148509165,
        y: -25.9193146099879641,
        z: 0.179258772950371181,
        vx: 0.00268067772490389322 * year,
        vy: 0.00162824170038242295 * year,
        vz: -0.0000951592254519715870 * year,
        mass: 0.0000515138902046611451 * solar_mass,
    };
    [sun, jupiter, saturn, uranus, neptune]
}

// Gives the sun the speed that keeps the whole system in place.
fn stop_drift(bodies: &mut [Body]) {
    let (mut px, mut py, mut pz) = (0.0, 0.0, 0.0);
    for b in bodies.iter() {
        px += b.vx * b.mass;
        py += b.vy * b.mass;
        pz += b.vz * b.mass;
    }
    let mass = bodies[0].mass;
    bodies[0].vx = -px / mass;
    bodies[0].vy = -py / mass;
    bodies[0].vz = -pz / mass;
}

fn energy(bodies: &[Body]) -> f64 {
    let mut e = 0.0;
    for i in 0..bodies.len() {
        let a = bodies[i];
        e += 0.5 * a.mass * (a.vx * a.vx + a.vy * a.vy + a.vz * a.vz);
        for b in &bodies[i + 1..] {
            let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
            e -= a.mass * b.mass / (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    e
}

fn advance(bodies: &mut [Body], dt: f64) {
    for i in 0..bodies.len() {
        for j in i + 1..bodies.len() {
            let (a, b) = (bodies[i], bodies[j]);
            let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
            let square = dx * dx + dy * dy + dz * dz;
            let pull = dt / (square * square.sqrt());
            bodies[i].vx -= dx * b.mass * pull;
            bodies[i].vy -= dy * b.mass * pull;
            bodies[i].vz -= dz * b.mass * pull;
            bodies[j].vx += dx * a.mass * pull;
            bodies[j].vy += dy * a.mass * pull;
            bodies[j].vz += dz * a.mass * pull;
        }
    }
    for b in bodies {
        b.x += dt * b.vx;
        b.y += dt * b.vy;
        b.z += dt * b.vz;
    }
}

fn main() {
    let steps: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(5_000_000);
    let mut bodies = system();
    stop_drift(&mut bodies);
    println!("{:?}", energy(&bodies));
    for _ in 0..steps {
        advance(&mut bodies, 0.01);
    }
    println!("{:?}", energy(&bodies));
}
