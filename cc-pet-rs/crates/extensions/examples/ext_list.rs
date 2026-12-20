//! Print what the panel's Extensions tab would show for this machine.
fn main() {
    println!("{}", serde_json::to_string_pretty(&cc_pet_extensions::list()).unwrap());
}
