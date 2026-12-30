use crate::model::download_file;
use crate::settings::{CleanupContext, CleanupModel, CleanupStructure, CleanupStyling};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io;
use std::net::TcpListener;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const LLAMA_CPP_RELEASE: &str = "b13815";
const LLAMA_CPP_WIN_CPU_ZIP_URL: &str =
    "https://github.com/ggml-org/llama.cpp/releases/download/b13815/llama-b13815-bin-win-cpu-x64.zip";

const SOTTO_GGUF_FILE: &str = "sotto-cleanup-350m-Q4_K_M.gguf";
const SOTTO_GGUF_URL: &str =
    "https://huggingface.co/scribekey/sotto-cleanup-350m-gguf/resolve/main/sotto-cleanup-350m-Q4_K_M.gguf";
const SOTTO_MIN_BYTES: u64 = 200_000_000;

const S1_MINI_GGUF_FILE: &str = "s1-mini-q4_k_m.gguf";
const S1_MINI_GGUF_URL: &str =
    "https://huggingface.co/superwhisper/s1-mini-GGUF/resolve/main/s1-mini-q4_k_m.gguf";
const S1_MINI_MIN_BYTES: u64 = 450_000_000;

/// Exact required system prompt from `superwhisper/s1-mini-GGUF`.
const S1_MINI_SYSTEM_PROMPT: &str = "You are a text normalizer for speech-to-text transcripts. The input begins with a control line specifying the styling, structure, and context settings; clean the transcript to match those settings and output only the cleaned text.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CleanupOptions {
    pub styling: CleanupStyling,
    pub structure: CleanupStructure,
    pub context: CleanupContext,
}

#[derive(Serialize)]
struct CompletionRequest<'a> {
    prompt: &'a str,
    temperature: f32,
    top_k: i32,
    top_p: f32,
    repeat_penalty: f32,
    n_predict: usize,
    stop: Vec<&'a str>,
    cache_prompt: bool,
    id_slot: i32,
}

#[derive(Deserialize)]
struct CompletionResponse {
    content: String,
}

pub struct CleanupEngine {
    model: CleanupModel,
    threads: i32,
    port: u16,
    child: Child,
    job_handle: Option<HANDLE>,
    agent: ureq::Agent,
}

impl CleanupEngine {
    pub fn ensure_assets<F>(
        runtime_root: &Path,
        models_root: &Path,
        model: CleanupModel,
        mut on_status: F,
    ) -> Result<(), String>
    where
        F: FnMut(&str),
    {
        if model == CleanupModel::Off {
            return Ok(());
        }
        let _ = ensure_llama_server(runtime_root, &mut on_status)?;
        let _ = ensure_cleanup_model(models_root, model, &mut on_status)?;
        Ok(())
    }

    pub fn start_or_download<F>(
        runtime_root: &Path,
        models_root: &Path,
        model: CleanupModel,
        threads: i32,
        mut on_status: F,
    ) -> Result<Option<Self>, String>
    where
        F: FnMut(&str),
    {
        if model == CleanupModel::Off {
            return Ok(None);
        }

        let server_exe = ensure_llama_server(runtime_root, &mut on_status)?;
        let model_path = ensure_cleanup_model(models_root, model, &mut on_status)?;

        on_status(&format!("Loading {}…", model.label()));
        let port = pick_ephemeral_port()?;
        let threads_str = threads.clamp(1, 16).to_string();
        let port_str = port.to_string();

        let mut cmd = Command::new(&server_exe);
        cmd.arg("-m")
            .arg(&model_path)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(&port_str)
            .arg("-t")
            .arg(&threads_str)
            .arg("-tb")
            .arg(&threads_str)
            .arg("--no-repack")
            .arg("-c")
            .arg("1536")
            .arg("-b")
            .arg("512")
            .arg("-ub")
            .arg("256")
            .arg("-fa")
            .arg("on")
            .arg("-ctk")
            .arg("q8_0")
            .arg("-ctv")
            .arg("q8_0")
            .arg("-ngl")
            .arg("0")
            .arg("-np")
            .arg("1")
            .arg("--temp")
            .arg("0")
            .arg("--no-webui")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start llama-server.exe: {e}"))?;

        let job_handle = attach_kill_on_close_job(&child);

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout_read(Duration::from_secs(45))
            .build();

        if let Err(err) = wait_until_healthy(&agent, port, &mut child, Duration::from_secs(45)) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = job_handle {
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
            return Err(err);
        }

        Ok(Some(Self {
            model,
            threads,
            port,
            child,
            job_handle,
            agent,
        }))
    }

    pub fn model(&self) -> CleanupModel {
        self.model
    }

    pub fn threads(&self) -> i32 {
        self.threads
    }

    pub fn clean(&self, raw_transcript: &str, opts: CleanupOptions) -> Result<String, String> {
        let trimmed = raw_transcript.trim();
        if trimmed.is_empty() {
            return Ok(String::new());
        }

        let prompt = build_prompt(self.model, trimmed, opts);
        let n_predict = ((trimmed.len() / 2) + 96).clamp(128, 768);
        let (repeat_penalty, stop) = match self.model {
            CleanupModel::Sotto350m => (1.05, vec!["###", "<|im_end|>"]),
            CleanupModel::S1Mini => (1.0, vec!["<|im_end|>"]),
            CleanupModel::Off => return Ok(trimmed.to_string()),
        };

        let req = CompletionRequest {
            prompt: &prompt,
            temperature: 0.0,
            top_k: 1,
            top_p: 1.0,
            repeat_penalty,
            n_predict,
            stop,
            cache_prompt: true,
            id_slot: 0,
        };

        let url = format!("http://127.0.0.1:{}/completion", self.port);
        let body = serde_json::to_string(&req)
            .map_err(|e| format!("JSON encode failed: {e}"))?;
        let resp = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json")
            .send_string(&body)
            .map_err(|e| format!("Cleanup request failed: {e}"))?;

        let resp_text = resp
            .into_string()
            .map_err(|e| format!("Cleanup response read failed: {e}"))?;
        let parsed: CompletionResponse = serde_json::from_str(&resp_text)
            .map_err(|e| format!("Cleanup response parse failed: {e}"))?;

        Ok(parse_cleanup_output(self.model, &parsed.content))
    }
}

impl Drop for CleanupEngine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(h) = self.job_handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

pub fn build_prompt(model: CleanupModel, raw_transcript: &str, opts: CleanupOptions) -> String {
    match model {
        CleanupModel::Sotto350m => {
            format!("### Input:\n{raw_transcript}\n\n### Output:\n")
        }
        CleanupModel::S1Mini => {
            format!(
                "<|im_start|>system\n{S1_MINI_SYSTEM_PROMPT}<|im_end|>\n<|im_start|>user\n[Styling: {}] [Structure: {}] [Context: {}]\n{raw_transcript}<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n",
                opts.styling.as_control_value(),
                opts.structure.as_control_value(),
                opts.context.as_control_value(),
            )
        }
        CleanupModel::Off => raw_transcript.to_string(),
    }
}

pub fn parse_cleanup_output(model: CleanupModel, raw_output: &str) -> String {
    match model {
        CleanupModel::Sotto350m => {
            let before_marker = raw_output.split("###").next().unwrap_or(raw_output);
            before_marker.trim().to_string()
        }
        CleanupModel::S1Mini => raw_output.trim().to_string(),
        CleanupModel::Off => raw_output.trim().to_string(),
    }
}

fn ensure_llama_server<F>(runtime_root: &Path, on_status: &mut F) -> Result<PathBuf, String>
where
    F: FnMut(&str),
{
    let release_dir = runtime_root.join(LLAMA_CPP_RELEASE);
    let server_exe = release_dir.join("llama-server.exe");
    let llama_dll = release_dir.join("llama.dll");
    let exe_ok = fs::metadata(&server_exe).map(|m| m.len() >= 4_096).unwrap_or(false);
    let dll_ok = fs::metadata(&llama_dll)
        .map(|m| m.len() >= 1_000_000)
        .unwrap_or(false);
    if exe_ok && dll_ok {
        return Ok(server_exe);
    }

    fs::create_dir_all(&release_dir).map_err(|e| format!("create runtime dir failed: {e}"))?;
    let zip_path = runtime_root.join(format!("llama-{LLAMA_CPP_RELEASE}-win-cpu-x64.zip"));
    on_status("Downloading llama.cpp CPU runtime…");
    download_file(LLAMA_CPP_WIN_CPU_ZIP_URL, &zip_path, |done, total| {
        if let Some(total) = total
            && total > 0
        {
            let pct = (done * 100) / total;
            on_status(&format!("Downloading llama.cpp CPU runtime ({pct}%)"));
        }
    })?;

    on_status("Extracting llama.cpp CPU runtime…");
    extract_llama_runtime(&zip_path, &release_dir)?;
    let _ = fs::remove_file(&zip_path);

    if !server_exe.exists() {
        return Err(format!(
            "llama-server.exe was not found after extracting {}",
            release_dir.display()
        ));
    }
    Ok(server_exe)
}

fn extract_llama_runtime(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("open runtime zip failed: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("read runtime zip failed: {e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry {i} failed: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let Some(name) = Path::new(entry.name())
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_string())
        else {
            continue;
        };
        let keep = name.eq_ignore_ascii_case("llama-server.exe")
            || name.to_ascii_lowercase().ends_with(".dll");
        if !keep {
            continue;
        }
        let out_path = dest_dir.join(&name);
        let mut out_file =
            File::create(&out_path).map_err(|e| format!("create {} failed: {e}", out_path.display()))?;
        io::copy(&mut entry, &mut out_file)
            .map_err(|e| format!("extract {} failed: {e}", out_path.display()))?;
    }
    Ok(())
}

fn ensure_cleanup_model<F>(
    models_root: &Path,
    model: CleanupModel,
    on_status: &mut F,
) -> Result<PathBuf, String>
where
    F: FnMut(&str),
{
    let (filename, url, min_bytes) = match model {
        CleanupModel::Sotto350m => (SOTTO_GGUF_FILE, SOTTO_GGUF_URL, SOTTO_MIN_BYTES),
        CleanupModel::S1Mini => (S1_MINI_GGUF_FILE, S1_MINI_GGUF_URL, S1_MINI_MIN_BYTES),
        CleanupModel::Off => return Err("Cleanup model is off".into()),
    };

    let dest = models_root.join(filename);
    if fs::metadata(&dest).map(|m| m.len() >= min_bytes).unwrap_or(false) {
        return Ok(dest);
    }

    on_status(&format!("Downloading {}…", model.label()));
    download_file(url, &dest, |done, total| {
        if let Some(total) = total
            && total > 0
        {
            let pct = (done * 100) / total;
            on_status(&format!("Downloading {} ({pct}%)", model.short_label()));
        }
    })?;
    Ok(dest)
}

fn pick_ephemeral_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Failed to allocate local port for cleanup engine: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed to query local port: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

fn wait_until_healthy(
    agent: &ureq::Agent,
    port: u16,
    child: &mut Child,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let url = format!("http://127.0.0.1:{port}/health");
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("llama-server exited early with status {status}"));
        }
        match agent.get(&url).call() {
            Ok(resp) if resp.status() == 200 => return Ok(()),
            _ => thread::sleep(Duration::from_millis(60)),
        }
    }
    Err("Timed out waiting for local cleanup engine to become ready".into())
}

fn attach_kill_on_close_job(child: &Child) -> Option<HANDLE> {
    unsafe {
        let Ok(job) = CreateJobObjectW(None, None) else {
            return None;
        };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok_set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .is_ok();
        let proc_handle = HANDLE(child.as_raw_handle());
        if ok_set && AssignProcessToJobObject(job, proc_handle).is_ok() {
            Some(job)
        } else {
            let _ = CloseHandle(job);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_sotto_prompt_without_duplicate_bos() {
        let p = build_prompt(
            CleanupModel::Sotto350m,
            "uh send it by friday",
            CleanupOptions {
                styling: CleanupStyling::SemiFormal,
                structure: CleanupStructure::Prose,
                context: CleanupContext::General,
            },
        );
        assert_eq!(p, "### Input:\nuh send it by friday\n\n### Output:\n");
    }

    #[test]
    fn builds_exact_s1_mini_prompt() {
        let p = build_prompt(
            CleanupModel::S1Mini,
            "um hello world",
            CleanupOptions {
                styling: CleanupStyling::Formal,
                structure: CleanupStructure::Lists,
                context: CleanupContext::Email,
            },
        );
        assert!(p.starts_with("<|im_start|>system\nYou are a text normalizer for speech-to-text transcripts."));
        assert!(p.contains("[Styling: formal] [Structure: lists] [Context: email]\num hello world<|im_end|>"));
        assert!(p.ends_with("<|im_start|>assistant\n<think>\n\n</think>\n\n"));
    }

    #[test]
    fn strips_sotto_stop_marker() {
        assert_eq!(
            parse_cleanup_output(CleanupModel::Sotto350m, " Send it by Friday.\n### Input:\nfoo"),
            "Send it by Friday."
        );
        assert_eq!(parse_cleanup_output(CleanupModel::S1Mini, "  "), "");
    }
}
