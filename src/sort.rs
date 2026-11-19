//! Ordenar sin repetir el algoritmo en cada llamada.
//!
//! Los `sort*` de la biblioteca estándar son genéricos sobre el tipo y sobre el cierre: cada
//! llamada deja en el binario su propia copia del algoritmo (3–6 KB; con 23 llamadas, 120 KB).
//! Aquí se ordena siempre lo mismo, una lista de posiciones con un comparador `dyn`, y después
//! se colocan los elementos en ese orden: el algoritmo está una sola vez. Es algo más lento, pero
//! solo se ordenan listas de la interfaz. `clippy.toml` avisa si se usan los de la biblioteca.
//!
//! Todas las funciones son estables: lo que empata queda en el orden en que estaba.

use std::cmp::Ordering;

/// Ordena con `cmp`.
pub fn by<T>(v: &mut [T], mut cmp: impl FnMut(&T, &T) -> Ordering) {
    let idx = order(v.len(), &mut |a, b| cmp(&v[a], &v[b]));
    place(v, idx);
}

/// Ordena por la clave que da `key`, que se calcula en cada comparación.
pub fn by_key<T, K: Ord>(v: &mut [T], mut key: impl FnMut(&T) -> K) {
    by(v, |a, b| key(a).cmp(&key(b)));
}

/// Ordena por la clave que da `key`, que se calcula una sola vez por elemento: para claves caras,
/// como un `to_lowercase`.
pub fn by_cached_key<T, K: Ord>(v: &mut [T], key: impl FnMut(&T) -> K) {
    let keys: Vec<K> = v.iter().map(key).collect();
    let idx = order(v.len(), &mut |a, b| keys[a].cmp(&keys[b]));
    place(v, idx);
}

/// Ordena de menor a mayor.
pub fn ascending<T: Ord>(v: &mut [T]) {
    by(v, T::cmp);
}

/// El orden de `0..len` según `cmp`: en la posición `k`, cuál de los elementos va ahí. Es el único
/// sitio con el algoritmo; sin `inline(never)`, LTO podría copiarlo en cada llamada.
#[inline(never)]
fn order(len: usize, cmp: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..len).collect();
    #[allow(clippy::disallowed_methods)]
    idx.sort_by(|&a, &b| cmp(a, b));
    idx
}

/// Coloca `v` según `idx` (lo que va en cada posición) con intercambios, sin copiar elementos.
fn place<T>(v: &mut [T], mut idx: Vec<usize>) {
    for start in 0..v.len() {
        // Se recorre el ciclo que empieza en `start`: el elemento que estaba ahí va avanzando hasta
        // su sitio. Cada posición colocada se marca apuntando a sí misma.
        let mut cur = start;
        loop {
            let src = idx[cur];
            idx[cur] = cur;
            if src == start {
                break;
            }
            v.swap(cur, src);
            cur = src;
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::unnecessary_sort_by)]
mod tests {
    use super::*;

    /// Números pseudoaleatorios, con muchas repeticiones para probar la estabilidad.
    fn data(n: usize, seed: u64) -> Vec<(u8, usize)> {
        let mut x = seed;
        (0..n)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                ((x % 16) as u8, i)
            })
            .collect()
    }

    #[test]
    fn same_as_std_and_stable() {
        for (n, seed) in [(0, 1), (1, 2), (2, 3), (7, 4), (100, 5), (1000, 6)] {
            let mut ours = data(n, seed);
            let mut std = ours.clone();
            by_key(&mut ours, |p| p.0);
            std.sort_by_key(|p| p.0);
            assert_eq!(ours, std, "n = {n}");

            let mut ours = data(n, seed);
            let mut std = ours.clone();
            by(&mut ours, |a, b| b.0.cmp(&a.0));
            std.sort_by(|a, b| b.0.cmp(&a.0));
            assert_eq!(ours, std, "n = {n}");

            let mut ours = data(n, seed);
            let mut std = ours.clone();
            by_cached_key(&mut ours, |p| p.0);
            std.sort_by_cached_key(|p| p.0);
            assert_eq!(ours, std, "n = {n}");

            let mut ours = data(n, seed);
            let mut std = ours.clone();
            ascending(&mut ours);
            std.sort();
            assert_eq!(ours, std, "n = {n}");
        }
    }

    #[test]
    fn moves_owned_values() {
        let mut v: Vec<String> = ["pera", "Manzana", "kiwi", "banana"].map(String::from).to_vec();
        by_cached_key(&mut v, |s| s.to_lowercase());
        assert_eq!(v, ["banana", "kiwi", "Manzana", "pera"]);
    }
}
