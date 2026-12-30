//! Check the component actually embedded by the CLI, including std's imports.
fn byte(bytes: &mut &[u8]) -> u8 {
    bytes.split_off_first().copied().unwrap()
}

fn number(bytes: &mut &[u8]) -> usize {
    let mut n = 0;
    for shift in (0..32).step_by(7) {
        let b = byte(bytes);
        n |= usize::from(b & 0x7f) << shift;
        if b < 128 {
            return n;
        }
    }
    panic!("invalid unsigned LEB128")
}

fn section<'a>(bytes: &mut &'a [u8]) -> &'a [u8] {
    let n = number(bytes);
    bytes.split_off(..n).unwrap()
}

// The Sakana Code host interface also contains file operations. The interface name
// alone cannot tell whether the guest calls them.
fn host_functions(mut module: &[u8]) -> Vec<&str> {
    assert_eq!(module.split_off(..8).unwrap(), b"\0asm\x01\0\0\0");
    let mut functions = Vec::new();
    while !module.is_empty() {
        let kind = byte(&mut module);
        let mut body = section(&mut module);
        if kind != 2 {
            continue;
        }
        for _ in 0..number(&mut body) {
            let namespace = section(&mut body);
            let name = section(&mut body);
            assert_eq!(byte(&mut body), 0, "expected a function import");
            number(&mut body);
            if namespace.starts_with(b"sakanacode:tool/") {
                functions.push(std::str::from_utf8(name).unwrap());
            }
        }
    }
    functions.sort_unstable();
    functions
}

#[test]
fn component_imports_match_allowlist() {
    let mut bytes = include_bytes!(env!("COMPONENT_PATH")).as_slice();
    assert_eq!(bytes.split_off(..8).unwrap(), b"\0asm\x0d\0\x01\0");
    let mut names = Vec::new();
    let mut main: &[u8] = &[];
    while !bytes.is_empty() {
        let kind = byte(&mut bytes);
        let mut body = section(&mut bytes);
        if kind == 1 && body.len() > main.len() {
            main = body;
        }
        if kind != 10 {
            continue;
        }
        for _ in 0..number(&mut body) {
            assert_eq!(byte(&mut body), 0);
            names.push(std::str::from_utf8(section(&mut body)).unwrap());
            assert_eq!(byte(&mut body), 5, "expected instance import");
            number(&mut body);
        }
        assert!(body.is_empty());
    }
    assert_eq!(host_functions(main), ["log", "parameters"]);
    names.sort_unstable();
    assert_eq!(
        names,
        include_str!("imports.txt").lines().collect::<Vec<_>>()
    );
}
