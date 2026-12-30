//! `set`으로 만든 변수. `$+n`과 `$-n`은 카운터라서 보낸 줄마다 값이 변한다.
//!
//! 카운터의 이름은 방향까지다(`+n`). 같은 이름의 `$n`, `$+n`, `$-n`은 함께 있을 수 없다.

use std::collections::BTreeMap;

use crate::expr::Value;
use crate::style::{self, Style};

const SIGNS: [char; 2] = ['+', '-'];

struct Variable {
    value: Value,
    /// 카운터가 한 번에 변하는 크기. 내려가는 카운터도 양수다
    step: Option<i128>,
}

#[derive(Default)]
pub struct Variables(BTreeMap<String, Variable>);

pub fn is_counter(name: &str) -> bool {
    name.starts_with(SIGNS)
}

pub fn color(name: &str) -> Style {
    if is_counter(name) {
        style::COUNTER
    } else {
        style::REFERENCE
    }
}

impl Variables {
    pub fn get(&self, name: &str) -> Result<&Value, String> {
        match self.0.get(name) {
            Some(variable) => Ok(&variable.value),
            None => Err(match self.namesake(name) {
                Some(other) => format!("${name} is not set, but ${other} is"),
                None => format!("${name} is not set"),
            }),
        }
    }

    pub fn set(&mut self, name: &str, value: Value) -> Result<(), String> {
        self.insert(name, Variable { value, step: None })
    }

    pub fn set_counter(&mut self, name: &str, start: i128, step: i128) -> Result<(), String> {
        if step < 1 {
            let hint = match name.strip_prefix('+') {
                Some(bare) => format!("use $-{bare} to go down"),
                None => format!("${name} already goes down"),
            };
            return Err(format!("step is 1 or more, {hint}"));
        }
        let value = Value::int(start);
        let step = Some(step);
        self.insert(name, Variable { value, step })
    }

    fn insert(&mut self, name: &str, variable: Variable) -> Result<(), String> {
        if let Some(other) = self.namesake(name) {
            return Err(format!("${other} is already there, unset ${other} first"));
        }
        self.0.insert(name.into(), variable);
        Ok(())
    }

    pub fn unset(&mut self, name: &str) -> Result<(), String> {
        self.get(name)?;
        self.0.remove(name);
        Ok(())
    }

    /// 카운터를 다음 값으로 옮긴다.
    pub fn advance(&mut self, name: &str) {
        if let Some(Variable {
            value: Value::Int { value, .. },
            step: Some(step),
        }) = self.0.get_mut(name)
        {
            *value = if name.starts_with('-') {
                value.saturating_sub(*step)
            } else {
                value.saturating_add(*step)
            };
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    /// 이름, 값, 카운터면 한 번에 변하는 크기.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Value, Option<i128>)> {
        let all = self.0.iter();
        all.map(|(name, variable)| (name, &variable.value, variable.step))
    }

    /// 방향만 다른 같은 이름의 변수.
    fn namesake(&self, name: &str) -> Option<String> {
        let bare = name.trim_start_matches(SIGNS);
        let mut names = ["", "+", "-"]
            .map(|sign| format!("{sign}{bare}"))
            .into_iter();
        names.find(|other| other != name && self.0.contains_key(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(variables: &Variables, name: &str) -> i128 {
        variables.get(name).unwrap().as_integer().unwrap()
    }

    #[test]
    fn counters_move_by_their_step() {
        let mut variables = Variables::default();
        variables.set_counter("+n", 64, 8).unwrap();
        variables.set_counter("-i", -1, 1).unwrap();
        for (n, i) in [(64, -1), (72, -2), (80, -3)] {
            assert_eq!(number(&variables, "+n"), n);
            assert_eq!(number(&variables, "-i"), i);
            variables.advance("+n");
            variables.advance("-i");
        }
        // 다시 정하면 처음부터
        variables.set_counter("+n", 1, 1).unwrap();
        variables.advance("+n");
        assert_eq!(number(&variables, "+n"), 2);
        variables.set_counter("+n", i128::MAX, 1).unwrap();
        variables.advance("+n");
        assert_eq!(number(&variables, "+n"), i128::MAX);
    }

    #[test]
    fn plain_variables_stay() {
        let mut variables = Variables::default();
        variables.set("base", Value::int(5)).unwrap();
        variables.advance("base");
        variables.advance("nope");
        assert_eq!(number(&variables, "base"), 5);
    }

    #[test]
    fn a_name_is_used_once() {
        let mut variables = Variables::default();
        variables.set_counter("+n", 1, 1).unwrap();
        let taken = Err("$+n is already there, unset $+n first".to_string());
        assert_eq!(variables.set("n", Value::int(1)), taken);
        assert_eq!(variables.set_counter("-n", 1, 1), taken);
        let missing = "$n is not set, but $+n is".to_string();
        assert_eq!(variables.get("n"), Err(missing.clone()));
        assert_eq!(variables.unset("n"), Err(missing));
        assert_eq!(variables.get("m"), Err("$m is not set".into()));
        variables.unset("+n").unwrap();
        variables.set("n", Value::int(1)).unwrap();
    }

    #[test]
    fn the_sign_gives_the_direction() {
        let mut variables = Variables::default();
        assert_eq!(
            variables.set_counter("+n", 1, 0),
            Err("step is 1 or more, use $-n to go down".into())
        );
        assert_eq!(
            variables.set_counter("-n", 1, -1),
            Err("step is 1 or more, $-n already goes down".into())
        );
        assert!(variables.is_empty());
    }
}
