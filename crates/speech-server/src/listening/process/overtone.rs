use super::preview::{self, PreviewInfo};
use std::path::Path;

fn validate(info: &PreviewInfo) -> Result<(), String> {
    if info.operation != "overtone" || info.rate != 48000 || info.frames == 0
        || !info.start.is_finite() || !info.end.is_finite() || info.start < 0.0
        || (info.end * 48000.0).round() - (info.start * 48000.0).round() != f64::from(info.frames)
    {
        return Err("invalid_selection".into());
    }
    Ok(())
}

pub(super) fn encode(path: &Path, info: &PreviewInfo) -> Result<Vec<f32>, String> {
    validate(info)?;
    let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.channels != 2 || spec.sample_rate != info.rate || reader.duration() != info.frames
        || spec.sample_format != hound::SampleFormat::Int || spec.bits_per_sample != 16
    {
        return Err("invalid_stereo_selection".into());
    }
    let mut samples = Vec::with_capacity(reader.len() as usize);
    for sample in reader.samples::<i16>() {
        if samples.len() % 8192 == 0 { crate::jobs::check_cancelled()?; }
        samples.push(f32::from(sample.map_err(|e| e.to_string())?) / 32768.0);
    }
    if samples.len() != info.frames as usize * 2 {
        return Err("short_stereo_selection".into());
    }
    Ok(samples)
}

pub(super) fn decode(samples: Vec<f32>, info: &PreviewInfo, dir: &Path) -> Result<preview::Output, String> {
    validate(info)?;
    if samples.len() != info.frames as usize * 2 || samples.iter().any(|s| !s.is_finite()) {
        return Err("invalid_audio".into());
    }
    let spec = hound::WavSpec { channels: 2, sample_rate: info.rate, bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float };
    let file = std::fs::File::create_new(dir.join("0.wav")).map_err(|e| e.to_string())?;
    let mut writer = hound::WavWriter::new(std::io::BufWriter::new(file), spec).map_err(|e| e.to_string())?;
    for block in samples.chunks(8192) {
        crate::jobs::check_cancelled()?;
        for sample in block { writer.write_sample(*sample).map_err(|e| e.to_string())?; }
    }
    writer.finalize().map_err(|e| e.to_string())?;
    Ok(preview::Output::Tracks(1))
}

#[cfg(test)]
impl super::Request {
    pub(crate) async fn overtone_preview(self, root: &Path, pid: &str,
        run: impl FnOnce(Vec<f32>) -> Vec<f32>) -> String {
        use crate::jobs;
        self.validate().unwrap();
        let source = preview::Source::capture(root, pid, self.rev, self.end).unwrap();
        let work = tempfile::tempdir().unwrap();
        let selected = work.path().join("selection.wav");
        let info = self.select(pid, &source.path, &selected).unwrap();
        let adapter = super::adapter(&self.operation).unwrap();
        assert!((adapter.encode)(&selected, &PreviewInfo { rate: 44100, ..info.clone() }).is_err());
        let mono = work.path().join("mono.wav");
        crate::audio::wavio::write_mono_f32(&mono, &vec![0.0; info.frames as usize], info.rate).unwrap();
        assert!((adapter.encode)(&mono, &info).is_err());
        let input = (adapter.encode)(&selected, &info).unwrap();
        assert_eq!(input, [0.25, -0.5].repeat(24000));
        let output = tempfile::tempdir().unwrap();
        for invalid in [vec![0.0; input.len() / 2], vec![f32::NAN; input.len()]] {
            assert!((adapter.decode)(invalid, &info, output.path()).is_err());
            assert!(!output.path().join("0.wav").exists());
        }
        let tracks = (adapter.decode)(run(input), &info, output.path()).unwrap();
        let queue = jobs::JobQueue::new();
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(pid));
        let job = queue.enqueue(meta, Box::new(move |_| preview::publish_output(source, info, output, tracks))).await.unwrap();
        let result = queue.wait(&job, 10).await.unwrap();
        assert_eq!(result["result"]["tracks"].as_array().unwrap().len(), 1);
        result["result"]["preview_id"].as_str().unwrap().into()
    }

    pub(crate) fn revoke_overtone(id: &str) {
        preview::revoke(id);
    }
}
