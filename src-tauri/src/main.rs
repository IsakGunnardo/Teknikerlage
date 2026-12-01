// Inget extra konsolfönster i Windows när programmet körs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    tekniker_lib::run()
}
