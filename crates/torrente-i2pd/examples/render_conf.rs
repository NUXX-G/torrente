//! Prints the i2pd.conf that Torrente generates (used to test it against a real i2pd).
fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let cfg = torrente_i2pd::RouterConfig::new(dir.into());
    cfg.write_files().expect("write config");
    print!("{}", cfg.render_conf());
}
