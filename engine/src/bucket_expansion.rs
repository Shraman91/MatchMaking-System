pub fn calculate_mmr_range(wait_time_secs: u64) -> i32 {
    75 + wait_time_secs.min(15) as i32 * 15
}

pub fn is_within_range(player_mmr: i32, target_mmr: i32, wait_time_secs: u64) -> bool {
    player_mmr.abs_diff(target_mmr) <= calculate_mmr_range(wait_time_secs) as u32
}

pub fn latency_limit(wait_time_secs: u64) -> u32 {
    100 + wait_time_secs.min(20) as u32 * 5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expansion_is_inclusive_and_caps_without_overflow() {
        assert_eq!(calculate_mmr_range(0), 75);
        assert_eq!(calculate_mmr_range(5), 150);
        assert_eq!(calculate_mmr_range(u64::MAX), 300);
        assert!(is_within_range(1000, 1105, 2));
        assert!(!is_within_range(1000, 1106, 2));
        assert!(!is_within_range(i32::MIN, i32::MAX, u64::MAX));
        assert_eq!(latency_limit(10), 150);
        assert_eq!(latency_limit(u64::MAX), 200);
    }
}
