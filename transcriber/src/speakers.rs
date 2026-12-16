use crate::voice::{likeness, unit};

#[derive(Debug, Clone, Copy)]
pub struct Spoken<'a> {
    pub print: &'a [f32],
    pub speech_s: f32,
}

pub const GROUPED_AS_ONE_VOICE: f32 = 0.45;
const ENOUGH_SPEECH_S: f32 = 1.0;
const REAL_SPEAKER_SHARE: f32 = 0.02;
const REAL_SPEAKER_S: (f32, f32) = (2.0, 10.0);

pub fn group(spoken: &[Spoken], alike: &dyn Fn(usize, usize) -> f32) -> Vec<usize> {
    let clear: Vec<usize> = (0..spoken.len()).filter(|i| spoken[*i].speech_s >= ENOUGH_SPEECH_S).collect();
    let mut groups = merge_alike(&clear, alike);
    let seconds = |group: &[usize]| group.iter().map(|i| spoken[*i].speech_s).sum::<f32>();
    groups.sort_by(|a, b| seconds(b).total_cmp(&seconds(a)));
    let everything: f32 = spoken.iter().map(|s| s.speech_s).sum();
    let real_speaker_s = (everything * REAL_SPEAKER_SHARE).clamp(REAL_SPEAKER_S.0, REAL_SPEAKER_S.1);
    let real = groups.iter().filter(|g| seconds(g) >= real_speaker_s).count().max(1);
    groups.truncate(real);
    let voices: Vec<Vec<f32>> = groups.iter().map(|g| average(g.iter().map(|i| &spoken[*i]))).collect();
    let mut speaker = vec![usize::MAX; spoken.len()];
    for (n, group) in groups.iter().enumerate() {
        group.iter().for_each(|i| speaker[*i] = n);
    }
    for (i, s) in spoken.iter().enumerate() {
        if speaker[i] == usize::MAX {
            speaker[i] = closest(s.print, voices.iter().map(Vec::as_slice)).map_or(0, |(n, _)| n);
        }
    }
    speaker
}

pub fn closest<'a>(print: &[f32], voices: impl Iterator<Item = &'a [f32]>) -> Option<(usize, f32)> {
    voices.map(|v| likeness(print, v)).enumerate().max_by(|a, b| a.1.total_cmp(&b.1))
}

pub fn average<'a>(spoken: impl Iterator<Item = &'a Spoken<'a>>) -> Vec<f32> {
    let mut sum: Vec<f32> = Vec::new();
    for s in spoken {
        sum.resize(s.print.len(), 0.0);
        sum.iter_mut().zip(s.print).for_each(|(total, x)| *total += x * s.speech_s);
    }
    unit(&sum)
}

fn merge_alike(members: &[usize], alike_spoken: &dyn Fn(usize, usize) -> f32) -> Vec<Vec<usize>> {
    let n = members.len();
    let mut groups: Vec<Vec<usize>> = members.iter().map(|i| vec![*i]).collect();
    let mut alike = vec![vec![0.0; n]; n];
    for a in 0..n {
        for b in a + 1..n {
            alike[a][b] = alike_spoken(members[a], members[b]);
            alike[b][a] = alike[a][b];
        }
    }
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
            Some(next) if alike[top][next] >= GROUPED_AS_ONE_VOICE => {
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

    fn speakers(said: &[([f32; 2], f32)]) -> Vec<usize> {
        let prints: Vec<Vec<f32>> = said.iter().map(|(print, _)| unit(print)).collect();
        let spoken: Vec<Spoken> = prints.iter().zip(said).map(|(print, (_, speech_s))| Spoken { print, speech_s: *speech_s }).collect();
        group(&spoken, &|a, b| likeness(spoken[a].print, spoken[b].print))
    }

    #[test]
    fn alike_voices_share_a_number_and_the_one_who_talks_most_comes_first() {
        assert_eq!(speakers(&[([1.0, 0.1], 4.0), ([0.0, 1.0], 9.0), ([1.0, 0.2], 4.0)]), [1, 0, 1]);
    }

    #[test]
    fn a_short_reply_goes_to_the_closest_voice_instead_of_a_new_one() {
        assert_eq!(speakers(&[([1.0, 0.0], 9.0), ([0.0, 1.0], 9.0), ([-0.5, 0.2], 0.6)])[2], 1);
    }

    #[test]
    fn a_cough_in_a_long_call_is_not_a_person() {
        assert!(speakers(&[([1.0, 0.0], 300.0), ([0.0, 1.0], 300.0), ([-1.0, 0.0], 3.0)])[2] < 2);
    }

    #[test]
    fn one_short_word_is_still_somebody() {
        assert_eq!(speakers(&[([1.0, 0.0], 0.4)]), [0]);
        assert_eq!(speakers(&[]), Vec::<usize>::new());
    }
}
