/// Читает число из поля с точкой или десятичной запятой.
///
/// # Errors
/// Отклоняет незавершённый ввод и нечисловые или бесконечные значения.
pub fn parse_number(input: &str) -> Result<f32, &'static str> {
    let value = input
        .trim()
        .replace(',', ".")
        .parse::<f32>()
        .map_err(|_| "Укажи число")?;
    if !value.is_finite() {
        return Err("Укажи конечное число");
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_input_accepts_both_separators_and_rejects_non_finite_values() {
        for value in [" -1,5 ", "-1.5"] {
            assert_eq!(parse_number(value), Ok(-1.5));
        }
        assert_eq!(parse_number("-"), Err("Укажи число"));
        for value in ["NaN", "inf", "-1e90"] {
            assert_eq!(parse_number(value), Err("Укажи конечное число"));
        }
    }
}
