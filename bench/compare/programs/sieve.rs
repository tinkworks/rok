fn main() {
    let n = 50000000;
    let composite: &mut [bool] = &mut vec![false; n + 1];
    composite[0] = true;
    composite[1] = true;
    let mut i = 2;
    while i * i <= n {
        if !composite[i] {
            let mut j = i * i;
            while j <= n {
                composite[j] = true;
                j += i;
            }
        }
        i += 1;
    }
    let mut c = 0;
    let mut k = 0;
    while k <= n {
        if !composite[k] {
            c += 1;
        }
        k += 1;
    }
    println!("{c}");
}
