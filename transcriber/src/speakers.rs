use std::ops::RangeInclusive;

use crate::voice::{likeness, unit};

#[derive(Debug, Clone)]
pub struct Spoken {
    pub print: Vec<f32>,
    pub speech_s: f32,
}

#[derive(Debug, Clone)]
pub struct Grouping {
    pub same_voice: f32,
    pub enough_speech_s: f32,
    pub real_speaker_share: f32,
    pub real_speaker_s: RangeInclusive<f32>,
}

impl Default for Grouping {
    fn default() -> Self {
        Self { same_voice: 0.45, enough_speech_s: 1.0, real_speaker_share: 0.02, real_speaker_s: 2.0..=10.0 }
    }
}

pub fn group(spoken: &[Spoken], grouping: &Grouping) -> Vec<usize> {
    let clear: Vec<usize> = (0..spoken.len()).filter(|i| spoken[*i].speech_s >= grouping.enough_speech_s).collect();
    let mut groups = merge_alike(&clear, spoken, grouping.same_voice);
    let seconds = |group: &[usize]| group.iter().map(|i| spoken[*i].speech_s).sum::<f32>();
    groups.sort_by(|a, b| seconds(b).total_cmp(&seconds(a)));
    let everything: f32 = spoken.iter().map(|s| s.speech_s).sum();
    let real_speaker_s =
        (everything * grouping.real_speaker_share).clamp(*grouping.real_speaker_s.start(), *grouping.real_speaker_s.end());
    let real = groups.iter().filter(|g| seconds(g) >= real_speaker_s).count().max(1);
    groups.truncate(real);
    let voices: Vec<Vec<f32>> = groups.iter().map(|g| average(g.iter().map(|i| &spoken[*i]))).collect();
    let mut speaker = vec![usize::MAX; spoken.len()];
    for (n, group) in groups.iter().enumerate() {
        group.iter().for_each(|i| speaker[*i] = n);
    }
    for (i, s) in spoken.iter().enumerate().filter(|(i, _)| speaker[*i] == usize::MAX).collect::<Vec<_>>() {
        speaker[i] = closest(&s.print, &voices).map_or(0, |(n, _)| n);
    }
    speaker
}

pub fn closest(print: &[f32], voices: &[Vec<f32>]) -> Option<(usize, f32)> {
    voices.iter().map(|v| likeness(print, v)).enumerate().max_by(|a, b| a.1.total_cmp(&b.1))
}

pub fn average<'a>(spoken: impl Iterator<Item = &'a Spoken>) -> Vec<f32> {
    let mut sum: Vec<f32> = Vec::new();
    for s in spoken {
        sum.resize(s.print.len(), 0.0);
        sum.iter_mut().zip(&s.print).for_each(|(total, x)| *total += x * s.speech_s);
    }
    unit(&sum)
}

fn merge_alike(members: &[usize], spoken: &[Spoken], same_voice: f32) -> Vec<Vec<usize>> {
    let n = members.len();
    let mut groups: Vec<Vec<usize>> = members.iter().map(|i| vec![*i]).collect();
    let mut alike: Vec<Vec<f32>> = members
        .iter()
        .map(|a| members.iter().map(|b| likeness(&spoken[*a].print, &spoken[*b].print)).collect())
        .collect();
    let mut open = vec![true; n];
    let mut chain: Vec<usize> = Vec::new();
    while let Some(top) = chain.last().copied().or_else(|| (0..n).find(|i| open[*i])) {
        if chain.is_empty() {
            chain.push(top);
        }
        let before = chain.len().checked_sub(2).map(|i| chain[i]);
        let best = (0..n)
            .filter(|i| *i != top && open[*i])
            .max_by(|a, b| alike[top][*a].total_cmp(&alike[top][*b]).then((Some(*a) == before).cmp(&(Some(*b) == before))));
        match best {
            Some(next) if alike[top][next] >= same_voice => {
                if Some(next) != before {
                    chain.push(next);
                    continue;
                }
                chain.truncate(chain.len() - 2);
                let (a, b) = (groups[top].len() as f32, groups[next].len() as f32);
                for k in 0..n {
                    let joint = (alike[top][k] * a + alike[next][k] * b) / (a + b);
                    alike[top][k] = joint;
                    alike[k][top] = joint;
                }
                let moved = std::mem::take(&mut groups[next]);
                groups[top].extend(moved);
                open[next] = false;
            }
            _ => {
                chain.pop();
                open[top] = false;
            }
        }
    }
    groups.retain(|g| !g.is_empty());
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(print: [f32; 2], speech_s: f32) -> Spoken {
        Spoken { print: unit(&print), speech_s }
    }

    fn speakers(spoken: &[Spoken]) -> Vec<usize> {
        group(spoken, &Grouping::default())
    }

    #[test]
    fn alike_voices_share_a_number_and_the_one_who_talks_most_comes_first() {
        let spoken = [said([1.0, 0.1], 4.0), said([0.0, 1.0], 9.0), said([1.0, 0.2], 4.0)];
        assert_eq!(speakers(&spoken), [1, 0, 1]);
    }

    #[test]
    fn a_short_reply_goes_to_the_closest_voice_instead_of_a_new_one() {
        let spoken = [said([1.0, 0.0], 9.0), said([0.0, 1.0], 9.0), said([-0.5, 0.2], 0.6)];
        assert_eq!(speakers(&spoken)[2], 1);
    }

    #[test]
    fn a_cough_in_a_long_call_is_not_a_person() {
        let spoken = [said([1.0, 0.0], 300.0), said([0.0, 1.0], 300.0), said([-1.0, 0.0], 3.0)];
        assert!(speakers(&spoken)[2] < 2);
    }

    #[test]
    fn one_short_word_is_still_somebody() {
        assert_eq!(speakers(&[said([1.0, 0.0], 0.4)]), [0]);
        assert_eq!(speakers(&[]), Vec::<usize>::new());
    }
}
