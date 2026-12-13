mod util;

use crate::util::shout;

pub struct Greeter;

impl Greeter {
    pub fn greet(&self, who: &str) -> String {
        self.polish(shout(who))
    }

    fn polish(&self, s: String) -> String {
        s
    }
}

pub fn run() -> String {
    helper();
    Greeter.greet("world")
}

fn helper() {}
