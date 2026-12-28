use git2::{Repository, StatusOptions, IndexAddOption, Signature, Commit};
use std::path::Path;
use tauri::command;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

pub(super) fn create_git_command() -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

// ─── Structs ──────────────────────────────────────────────────────────────────
#[derive(serde::Serialize, Debug)]
pub struct GitRemoteStatus {
    ahead: i32,
    behind: i32,
    has_remote: bool,
    has_upstream: bool,
}

#[derive(serde::Serialize, Debug)]
pub struct FileStatus {
    pub path: String,
    pub status: String,
}

#[derive(serde::Serialize, Debug)]
pub struct RepoInfo {
    pub current_branch: String,
    pub files: Vec<FileStatus>,
    pub has_commits: bool,
    pub is_worktree: bool,
    pub worktree_name: Option<String>,
}

#[derive(serde::Serialize, Debug)]
pub struct BranchInfo {
    pub name: String,
    pub is_current: bool,
    pub is_remote: bool,
}

#[derive(serde::Serialize, Debug)]
pub struct CommitInfo {
    pub id: String,
    pub message: String,
    pub author: String,
}

#[derive(serde::Serialize, Debug)]
pub struct ConflictData {
    pub ours: String,
    pub theirs: String,
    pub base: String,
    pub raw: String,
}

#[derive(serde::Serialize, Debug)]
pub struct FileDiffInfo {
    pub path: String,
    pub diff: String,
    pub additions: i32,
    pub deletions: i32,
}

#[derive(serde::Serialize, Debug)]
pub struct RepoState {
    pub is_rebasing: bool,
    pub is_merging: bool,
    pub is_cherry_picking: bool,
    pub current_operation: Option<String>,
}

// ─── Repository ───────────────────────────────────────────────────────────────

#[command]
pub fn open_repository(path: String) -> Result<RepoInfo, String> {
    log::info!("Abriendo repositorio en: {}", path);
    let repo_path = Path::new(&path);
    match Repository::open(repo_path) {
        Ok(repo) => {
            log::info!("Repositorio abierto correctamente");
            // Pasar false como has_pending_operation inicial
            get_repo_info(&repo, false)
        }
        Err(e) => {
            log::error!("Error abriendo repositorio: {}", e);
            Err(format!("No es un repositorio Git válido: {}", e))
        }
    }
}

#[command]
pub async fn clone_repository(url: String, path: String) -> Result<RepoInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Clonando {} en {}", url, path);
        let repo_path = std::path::Path::new(&path);
        if let Some(parent) = repo_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        match Repository::clone(&url, repo_path) {
            Ok(repo) => {
                log::info!("Clonado exitoso");
                get_repo_info(&repo, false)
            }
            Err(e) => {
                log::error!("Error clonando: {}", e);
                Err(format!("Error al clonar: {}", e))
            }
        }
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

#[command]
pub fn get_repo_status(repo_path: String) -> Result<RepoInfo, String> {
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    
    let git_dir = repo.path().to_path_buf();
    let is_cherry_picking = git_dir.join("CHERRY_PICK_HEAD").exists();
    let is_rebasing = git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists();
    let is_merging = git_dir.join("MERGE_HEAD").exists();
    
    let has_pending_operation = is_cherry_picking || is_rebasing || is_merging;
    
    log::info!("[get_repo_status] repo={} cherry={} rebase={} merge={}", 
        repo_path, is_cherry_picking, is_rebasing, is_merging);
    
    // Forzar recarga del índice desde disco para que libgit2 vea el estado real
    if has_pending_operation {
        if let Ok(mut index) = repo.index() {
            let _ = index.read(true);
        }
    }
    
    get_repo_info(&repo, has_pending_operation)
}

#[command]
pub fn get_repo_state(repo_path: String) -> Result<RepoState, String> {
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    let git_dir = repo.path();
    
    let is_rebasing = git_dir.join("rebase-merge").exists()
        || git_dir.join("rebase-apply").exists();
    
    let is_merging = git_dir.join("MERGE_HEAD").exists();
    
    let is_cherry_picking = git_dir.join("CHERRY_PICK_HEAD").exists();
    
    log::info!("[get_repo_state] git_dir={:?} cherry_picking={} merging={} rebasing={}", 
        git_dir, is_cherry_picking, is_merging, is_rebasing);
    
    let current_operation = if is_rebasing {
        Some("rebase".to_string())
    } else if is_merging {
        Some("merge".to_string())
    } else if is_cherry_picking {
        Some("cherry-pick".to_string())
    } else {
        None
    };
    
    Ok(RepoState {
        is_rebasing,
        is_merging,
        is_cherry_picking,
        current_operation,
    })
}

fn get_repo_info(repo: &Repository, has_pending_operation: bool) -> Result<RepoInfo, String> {
    let current_branch = match repo.head() {
        Ok(head) => head.shorthand().unwrap_or("detached").to_string(),
        Err(_) => "no-commits".to_string(),
    };
    let has_commits = repo.head().is_ok();
    let is_worktree = repo.is_worktree();
    let worktree_name = if is_worktree {
        repo.path()
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.to_string())
    } else {
        None
    };
    let mut opts = StatusOptions::new();
    opts.include_ignored(false);
    opts.include_untracked(true);
    opts.recurse_untracked_dirs(true);
    
    let mut files = match repo.statuses(Some(&mut opts)) {
        Ok(statuses) => {
            let mut file_list = Vec::new();
            for entry in statuses.iter() {
                let status = entry.status();
                let path = entry.path().unwrap_or("").to_string();
                let status_str = if status.is_conflicted() {
                    log::info!("Archivo en conflicto detectado por status: {}", path);
                    "conflicted".to_string()
                } else if status.is_index_new() || status.is_wt_new() {
                    "untracked".to_string()
                } else if status.is_index_modified() || status.is_wt_modified() {
                    "modified".to_string()
                } else if status.is_index_deleted() || status.is_wt_deleted() {
                    "deleted".to_string()
                } else {
                    "unknown".to_string()
                };
                file_list.push(FileStatus { path, status: status_str });
            }
            file_list
        }
        Err(e) => {
            log::warn!("Error obteniendo status: {}", e);
            Vec::new()
        }
    };
    
    // Si hay una operación pendiente, verificar también archivos con conflicto en el índice.
    // Esto es necesario porque libgit2's is_conflicted() puede no detectar todos los casos,
    // especialmente cuando el archivo en disco ya fue editado manualmente.
    if has_pending_operation {
        if let Ok(index) = repo.index() {
            log::info!("Verificando índice en busca de conflictos...");
            for entry in index.iter() {
                // index.iter() devuelve todas las entries incluyendo stages 1,2,3.
                // El stage se almacena en los bits 12-15 del campo flags.
                let stage = ((entry.flags >> 12) & 0x3) as i32;
                // Solo procesamos stage 0 (archivos normales) y stage 1 (base del conflicto)
                // para no procesar el mismo path tres veces.
                if stage > 1 { continue; }
                
                let path = String::from_utf8_lossy(&entry.path).to_string();
                
                // Verificar si el archivo tiene stages múltiples (conflicto real)
                let has_conflict_stages = index.get_path(Path::new(&path), 1).is_some()
                    || index.get_path(Path::new(&path), 2).is_some()
                    || index.get_path(Path::new(&path), 3).is_some();
                
                if has_conflict_stages {
                    // Si ya existe en la lista (ej: marcado como 'modified' por libgit2),
                    // actualizar su estado a 'conflicted'
                    if let Some(existing) = files.iter_mut().find(|f| f.path == path) {
                        if existing.status != "conflicted" {
                            log::info!("Actualizando archivo a conflicted (era {}): {}", existing.status, path);
                            existing.status = "conflicted".to_string();
                        }
                    } else {
                        log::info!("Archivo en conflicto encontrado en índice: {}", path);
                        files.push(FileStatus { 
                            path, 
                            status: "conflicted".to_string() 
                        });
                    }
                }
            }
        }
        
        // También verificar usando git status por si acaso.
        // En worktrees `repo.path()` es `.git/worktrees/<nombre>`, así que el
        // directorio de trabajo correcto es `repo.workdir()`.
        let repo_parent = repo
            .workdir()
            .map(|path| path.to_path_buf())
            .unwrap_or_else(|| repo.path().to_path_buf());
        
        let output = create_git_command()
            .args(["status", "--porcelain"])
            .current_dir(&repo_parent)
            .output();
            
        if let Ok(output) = output {
            let status_output = String::from_utf8_lossy(&output.stdout);
            for line in status_output.lines() {
                if line.len() < 3 { continue; }
                // Todos los códigos de estado que indican conflicto en git status --porcelain:
                // UU = both modified, AA = both added, DD = both deleted
                // AU = added by us, UA = added by them
                // DU = deleted by us, UD = deleted by them
                let xy = &line[..2];
                let is_conflict = matches!(xy, "UU" | "AA" | "DD" | "AU" | "UA" | "DU" | "UD");
                if is_conflict {
                    let path = line[3..].trim();
                    if !path.is_empty() {
                        // Actualizar a conflicted si ya existía con otro estado, o agregar si no estaba
                        if let Some(existing) = files.iter_mut().find(|f| f.path == path) {
                            if existing.status != "conflicted" {
                                log::info!("Actualizando a conflicted por porcelain (era {}): {}", existing.status, path);
                                existing.status = "conflicted".to_string();
                            }
                        } else {
                            log::info!("Archivo en conflicto detectado por git status ({}): {}", xy, path);
                            files.push(FileStatus { 
                                path: path.to_string(), 
                                status: "conflicted".to_string() 
                            });
                        }
                    }
                }
            }
        }
    }
    
    log::info!("[get_repo_info] total archivos: {}, conflictuados: {:?}", 
        files.len(),
        files.iter().filter(|f| f.status == "conflicted").map(|f| f.path.as_str()).collect::<Vec<_>>()
    );
    
    Ok(RepoInfo {
        current_branch,
        files,
        has_commits,
        is_worktree,
        worktree_name,
    })
}

#[command]
pub fn get_conflicted_files(repo_path: String) -> Result<Vec<String>, String> {
    log::info!("Obteniendo archivos en conflicto en: {}", repo_path);
    
    // Usar git status --porcelain para capturar todos los tipos de conflicto:
    // UU (both modified), AA (both added), DD (both deleted),
    // AU/UA (added by one side), DU/UD (deleted by one side)
    let output = create_git_command()
        .args(["status", "--porcelain"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error ejecutando git status: {}", e))?;
    
    let output_str = String::from_utf8_lossy(&output.stdout);
    let files: Vec<String> = output_str
        .lines()
        .filter(|line| {
            if line.len() < 2 { return false; }
            let xy = &line[..2];
            matches!(xy, "UU" | "AA" | "DD" | "AU" | "UA" | "DU" | "UD")
        })
        .filter_map(|line| {
            if line.len() > 3 {
                let path = line[3..].trim();
                if path.is_empty() { None } else { Some(path.to_string()) }
            } else {
                None
            }
        })
        .collect();
    
    log::info!("Archivos en conflicto encontrados: {:?}", files);
    Ok(files)
}

#[command]
pub fn get_conflict_stages(repo_path: String, file_path: String) -> Result<ConflictData, String> {
    log::info!("Obteniendo etapas de conflicto para: {}", file_path);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    
    let workdir = repo.workdir().ok_or("No workdir")?;
    let full_path = workdir.join(&file_path);
    let mut raw_content = String::new();
    if let Ok(content) = std::fs::read_to_string(&full_path) {
        raw_content = content;
    }

    let index = repo.index().map_err(|e| e.to_string())?;
    
    let mut ours = String::new();
    let mut theirs = String::new();
    let mut base = String::new();

    if let Some(entry) = index.get_path(Path::new(&file_path), 2) {
        if let Ok(blob) = repo.find_blob(entry.id) {
            ours = String::from_utf8_lossy(blob.content()).to_string();
        }
    }
    if let Some(entry) = index.get_path(Path::new(&file_path), 3) {
        if let Ok(blob) = repo.find_blob(entry.id) {
            theirs = String::from_utf8_lossy(blob.content()).to_string();
        }
    }
    if let Some(entry) = index.get_path(Path::new(&file_path), 1) {
        if let Ok(blob) = repo.find_blob(entry.id) {
            base = String::from_utf8_lossy(blob.content()).to_string();
        }
    }

    if (ours.is_empty() && theirs.is_empty()) && 
       (raw_content.contains("<<<<<<<") && raw_content.contains("=======") && raw_content.contains(">>>>>>>")) {
        base = raw_content.clone();
    }

    Ok(ConflictData { ours, theirs, base, raw: raw_content })
}

#[command]
pub fn resolve_conflict(repo_path: String, file_path: String, merged_text: String) -> Result<String, String> {
    log::info!("Resolviendo conflicto para: {}", file_path);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    
    let workdir = repo.workdir().ok_or("No workdir")?;
    let full_path = workdir.join(&file_path);
    std::fs::write(&full_path, merged_text).map_err(|e| e.to_string())?;

    let mut index = repo.index().map_err(|e| e.to_string())?;
    index.remove_path(Path::new(&file_path)).map_err(|e| e.to_string())?;
    index.add_path(Path::new(&file_path)).map_err(|e| e.to_string())?;
    index.write().map_err(|e| e.to_string())?;

    Ok("Conflict resolved successfully".to_string())
}

// ─── Commit ───────────────────────────────────────────────────────────────────

#[command]
pub fn commit_changes(repo_path: String, message: String, author_name: Option<String>, author_email: Option<String>, amend: Option<bool>) -> Result<String, String> {
    log::info!("Haciendo commit en: {} con mensaje: {}", repo_path, message);
    
    let is_amend = amend.unwrap_or(false);
    
    if is_amend {
        let stage = create_git_command()
            .args(["add", "-A"])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando git add -A: {}", e))?;
        if !stage.status.success() {
            let stderr = String::from_utf8_lossy(&stage.stderr);
            return Err(format!("Error al stagiar cambios: {}", stderr));
        }

        let mut cmd = create_git_command();
        cmd.args(["commit", "--amend", "-m", &message])
            .current_dir(&repo_path);
        
        if let Some(name) = &author_name {
            cmd.env("GIT_AUTHOR_NAME", name);
            cmd.env("GIT_COMMITTER_NAME", name);
        }
        if let Some(email) = &author_email {
            cmd.env("GIT_AUTHOR_EMAIL", email);
            cmd.env("GIT_COMMITTER_EMAIL", email);
        }
        
        let output = cmd.output().map_err(|e| format!("Error ejecutando git commit --amend: {}", e))?;
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            log::info!("Commit amendado correctamente");
            Ok(format!("Commit amendado: {}", stdout.trim()))
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!("Error al amendar commit: {}", stderr))
        }
    } else {
        let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
        let mut index = repo.index().map_err(|e| e.to_string())?;
        index.add_all(["*"].iter(), IndexAddOption::DEFAULT, None).map_err(|e| e.to_string())?;
        index.write().map_err(|e| e.to_string())?;
        
        let name = author_name.unwrap_or_else(|| "Git Editor User".to_string());
        let email = author_email.unwrap_or_else(|| "user@example.com".to_string());
        let signature = Signature::now(&name, &email).map_err(|e| e.to_string())?;
        
        let tree_id = index.write_tree().map_err(|e| e.to_string())?;
        let tree = repo.find_tree(tree_id).map_err(|e| e.to_string())?;
        let parent_commit = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
        let parents: Vec<&Commit> = parent_commit.as_ref().map_or(vec![], |p| vec![p]);
        let commit_id = repo.commit(Some("HEAD"), &signature, &signature, &message, &tree, &parents)
            .map_err(|e| e.to_string())?;
        log::info!("Commit creado: {}", commit_id);
        Ok(format!("Commit creado: {}", commit_id))
    }
}

// ─── Discard / Stage ──────────────────────────────────────────────────────────

#[command]
pub fn discard_changes(repo_path: String, file_path: String) -> Result<String, String> {
    log::info!("Descartando cambios en: {}", file_path);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;

    let is_tracked = repo.head()
        .ok()
        .and_then(|h| h.peel_to_tree().ok())
        .and_then(|tree| tree.get_path(Path::new(&file_path)).ok())
        .is_some();

    if is_tracked {
        let mut checkout_opts = git2::build::CheckoutBuilder::new();
        checkout_opts.path(file_path.as_str());
        checkout_opts.force();
        repo.checkout_head(Some(&mut checkout_opts))
            .map_err(|e| format!("Error al restaurar archivo: {}", e))?;
    } else {
        let workdir = repo.workdir().ok_or("No workdir")?;
        let full_path = workdir.join(&file_path);
        if full_path.is_file() {
            std::fs::remove_file(&full_path)
                .map_err(|e| format!("Error al eliminar archivo: {}", e))?;
        } else if full_path.is_dir() {
            std::fs::remove_dir_all(&full_path)
                .map_err(|e| format!("Error al eliminar directorio: {}", e))?;
        }
    }

    Ok(format!("ok:{}", file_path))
}

#[command]
pub fn get_file_diff(repo_path: String, file_path: String) -> Result<String, String> {
    log::info!("Obteniendo diff de: {}", file_path);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    let mut diff_opts = git2::DiffOptions::new();
    diff_opts.pathspec(file_path.clone());
    let tree = match repo.head() {
        Ok(head) => head.peel_to_tree().ok(),
        Err(_) => None,
    };
    let diff = match tree {
        Some(tree) => repo.diff_tree_to_workdir(Some(&tree), Some(&mut diff_opts)),
        None => repo.diff_tree_to_workdir(None, Some(&mut diff_opts)),
    }.map_err(|e| e.to_string())?;

    let mut diff_text = String::new();
    diff.print(git2::DiffFormat::Patch, |_delta, _hunk, line| {
        let origin = line.origin();
        let content = String::from_utf8_lossy(line.content());
        match origin {
            '+' | '-' | ' ' | '@' => diff_text.push_str(&format!("{}{}", origin, content)),
            _ => {}
        }
        true
    }).map_err(|e| e.to_string())?;

    if diff_text.is_empty() {
        Ok("NO_CHANGES".to_string())
    } else {
        Ok(diff_text)
    }
}

#[command]
pub fn get_commit_diff(repo_path: String, commit_id: String) -> Result<String, String> {
    log::info!("Obteniendo diff del commit: {}", commit_id);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;

    let oid = git2::Oid::from_str(&commit_id).map_err(|e| e.to_string())?;
    let commit = repo.find_commit(oid).map_err(|e| e.to_string())?;
    let commit_tree = commit.tree().map_err(|e| e.to_string())?;

    let parent_tree = if commit.parent_count() > 0 {
        let parent = commit.parent(0).map_err(|e| e.to_string())?;
        Some(parent.tree().map_err(|e| e.to_string())?)
    } else {
        None
    };

    let diff = repo.diff_tree_to_tree(
        parent_tree.as_ref(),
        Some(&commit_tree),
        None,
    ).map_err(|e| e.to_string())?;

    let mut diff_text = String::new();
    diff.print(git2::DiffFormat::Patch, |_delta, _hunk, line| {
        let origin = line.origin();
        let content = String::from_utf8_lossy(line.content());
        match origin {
            '+' | '-' | ' ' | '@' => diff_text.push_str(&format!("{}{}", origin, content)),
            _ => {}
        }
        true
    }).map_err(|e| e.to_string())?;

    if diff_text.is_empty() {
        Ok("NO_CHANGES".to_string())
    } else {
        Ok(diff_text)
    }
}

#[command]
pub fn get_commit_diff_structured(repo_path: String, commit_id: String) -> Result<Vec<FileDiffInfo>, String> {
    log::info!("Obteniendo diff estructurado del commit: {}", commit_id);

    // Check if merge commit (has >1 parent)
    let parents_output = create_git_command()
        .args(["rev-list", "--parents", "-1", &commit_id])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error checking parents: {}", e))?;
    let parents_str = String::from_utf8_lossy(&parents_output.stdout);
    let parent_count = parents_str.trim().split_whitespace().count().saturating_sub(1);

    // For merge commits, use diff against the first parent (three-dot range shows branch changes)
    // For regular commits, use git show
    let diff_output = if parent_count > 1 {
        create_git_command()
            .args(["diff", "--unified=3", &format!("{}^1", commit_id), &commit_id])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando git diff para merge: {}", e))?
    } else {
        create_git_command()
            .args(["show", "--format=", "--unified=3", &commit_id])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando git show: {}", e))?
    };
        
    let diff_content = String::from_utf8_lossy(&diff_output.stdout);
    
    let mut result = Vec::new();
    let mut current_file = String::new();
    let mut current_diff = String::new();
    let mut additions = 0;
    let mut deletions = 0;
    
    for line in diff_content.lines() {
        if line.starts_with("diff --git ") {
            // Save the previous file's diff if it exists
            if !current_file.is_empty() {
                result.push(FileDiffInfo {
                    path: current_file.clone(),
                    diff: current_diff.clone(),
                    additions,
                    deletions,
                });
            }
            
            current_diff.clear();
            additions = 0;
            deletions = 0;
            
            // Extract the filename. Format is "diff --git a/path b/path"
            let path_part = &line["diff --git ".len()..];
            // Handle quotes for files with spaces
            if path_part.starts_with('"') {
                if let Some(end_quote) = path_part[1..].find('"') {
                    let _a_path = &path_part[1..=end_quote];
                    // The b_path will start after `a_path" "b/`
                    let b_path_marker = format!("\" \"b/");
                    if let Some(b_idx) = path_part.find(&b_path_marker) {
                        let b_start = b_idx + b_path_marker.len() - 2; // Keep 'b/'
                        if let Some(b_end) = path_part[b_start + 1..].find('"') {
                            current_file = path_part[b_start + 2..b_start + 1 + b_end].to_string();
                        }
                    }
                }
            } else {
                // If there's " b/", use it to split
                if let Some(b_idx) = path_part.rfind(" b/") {
                    current_file = path_part[b_idx + 3..].to_string();
                } else {
                    current_file = path_part.to_string(); // Fallback
                }
            }
            
            current_diff.push_str(line);
            current_diff.push('\n');
        } else {
            if !current_file.is_empty() {
                if line.starts_with('+') && !line.starts_with("+++") {
                    additions += 1;
                } else if line.starts_with('-') && !line.starts_with("---") {
                    deletions += 1;
                }
                current_diff.push_str(line);
                current_diff.push('\n');
            }
        }
    }
    
    // Add the last file
    if !current_file.is_empty() {
        result.push(FileDiffInfo {
            path: current_file,
            diff: current_diff,
            additions,
            deletions,
        });
    }
    
    log::info!("Se encontraron {} archivos modificados", result.len());
    Ok(result)
}

#[command]
pub async fn push_branch(repo_path: String, branch_name: String, force: Option<bool>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Haciendo push de la rama {} en {}", branch_name, repo_path);
        
        let mut args = vec!["push".to_string()];
        if force.unwrap_or(false) {
            args.push("-f".to_string());
        }
        args.extend(["-u".to_string(), "origin".to_string(), branch_name]);
        
        let output = create_git_command()
            .args(&args)
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando git push: {}", e))?;
            
        if output.status.success() {
            Ok("Push completado con éxito".to_string())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).to_string();
            Err(format!("Error en git push:\n{}", stderr))
        }
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

#[command]
pub fn get_commit_timestamp(repo_path: String, commit_id: String) -> Result<i64, String> {
    let output = create_git_command()
        .args(["show", "-s", "--format=%ct", &commit_id])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error obteniendo timestamp: {}", e))?;
    
    let timestamp_str = String::from_utf8_lossy(&output.stdout);
    let timestamp = timestamp_str.trim().parse::<i64>().unwrap_or(0);
    Ok(timestamp)
}

#[command]
pub fn stage_file(repo_path: String, file_path: String) -> Result<String, String> {
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    let mut index = repo.index().map_err(|e| e.to_string())?;
    index.add_path(std::path::Path::new(&file_path)).map_err(|e| e.to_string())?;
    index.write().map_err(|e| e.to_string())?;
    Ok(format!("✅ Archivo stageado: {}", file_path))
}

#[command]
pub fn unstage_file(repo_path: String, file_path: String) -> Result<String, String> {
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    let mut index = repo.index().map_err(|e| e.to_string())?;
    index.remove_path(std::path::Path::new(&file_path)).map_err(|e| e.to_string())?;
    index.write().map_err(|e| e.to_string())?;
    Ok(format!("✅ Archivo unstaged: {}", file_path))
}

// ─── Branches ─────────────────────────────────────────────────────────────────

#[command]
pub fn list_branches(repo_path: String) -> Result<Vec<BranchInfo>, String> {
    log::info!("Listando ramas en: {}", repo_path);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    let current_branch = match repo.head() {
        Ok(head) => head.shorthand().unwrap_or("").to_string(),
        Err(_) => String::new(),
    };
    let mut branches = Vec::new();

    let local_iter = repo.branches(Some(git2::BranchType::Local)).map_err(|e| e.to_string())?;
    for br in local_iter {
        let (b, _) = br.map_err(|e| e.to_string())?;
        let name = b.name().map_err(|e| e.to_string())?.unwrap_or("").to_string();
        if !name.is_empty() {
            branches.push(BranchInfo { is_current: name == current_branch, name, is_remote: false });
        }
    }

    let remote_iter = repo.branches(Some(git2::BranchType::Remote)).map_err(|e| e.to_string())?;
    for br in remote_iter {
        let (b, _) = br.map_err(|e| e.to_string())?;
        let name = b.name().map_err(|e| e.to_string())?.unwrap_or("").to_string();
        if !name.is_empty() {
            branches.push(BranchInfo { is_current: false, name, is_remote: true });
        }
    }
    Ok(branches)
}

/// Devuelve la ruta del worktree que tiene checkouteada la rama, si no es el
/// repositorio actual.
fn branch_worktree_path(repo_path: &Path, branch_name: &str) -> Result<Option<String>, String> {
    let output = create_git_command()
        .args(["worktree", "list", "--porcelain"])
        .current_dir(repo_path)
        .output()
        .map_err(|e| format!("No se pudieron listar los worktrees: {e}"))?;

    if !output.status.success() {
        return Ok(None);
    }

    let expected = format!("refs/heads/{branch_name}");
    let text = String::from_utf8_lossy(&output.stdout);
    let mut current_worktree: Option<String> = None;

    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            current_worktree = Some(path.to_string());
        } else if let Some(branch) = line.strip_prefix("branch ") {
            if branch.trim() == expected {
                return Ok(current_worktree);
            }
        }
    }

    Ok(None)
}

/// Valida antes de tocar el índice/worktree que la rama no esté checkouteada
/// en otro worktree. Git no permite la misma rama en dos worktrees y, si se
/// intenta, `set_head` falla después de `checkout_tree` y deja cambios staged.
fn ensure_branch_not_in_other_worktree(
    repo_path: &Path,
    repo: &Repository,
    branch_name: &str,
) -> Result<(), String> {
    let current = repo
        .head()
        .ok()
        .and_then(|head| head.shorthand().map(|name| name.to_string()));

    if current.as_deref() == Some(branch_name) {
        return Ok(());
    }

    if let Some(owner) = branch_worktree_path(repo_path, branch_name)? {
        return Err(format!("BRANCH_IN_OTHER_WORKTREE:{owner}"));
    }

    Ok(())
}

#[command]
pub fn switch_branch(repo_path: String, branch_name: String) -> Result<RepoInfo, String> {
    log::info!("Cambiando a rama: {}", branch_name);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;

    ensure_branch_not_in_other_worktree(Path::new(&repo_path), &repo, &branch_name)?;

    let mut status_opts = StatusOptions::new();
    status_opts.include_untracked(true);
    status_opts.include_ignored(false);
    let statuses = repo.statuses(Some(&mut status_opts)).map_err(|e| e.to_string())?;
    if !statuses.is_empty() {
        return Err("DIRTY_WORKING_TREE".to_string());
    }

    let branch = repo.find_branch(&branch_name, git2::BranchType::Local)
        .map_err(|e| format!("Rama no encontrada: {}", e))?;
    let ref_name = branch.get().name().ok_or("Nombre de referencia inválido")?.to_string();
    let obj = repo.revparse_single(&ref_name).map_err(|e| e.to_string())?;
    repo.checkout_tree(&obj, None).map_err(|e| format!("Error en checkout: {}", e))?;
    repo.set_head(&ref_name).map_err(|e| format!("Error actualizando HEAD: {}", e))?;
    get_repo_info(&repo, false)
}

#[command]
pub fn switch_branch_force(repo_path: String, branch_name: String) -> Result<RepoInfo, String> {
    log::info!("Forzando cambio a rama: {}", branch_name);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;

    ensure_branch_not_in_other_worktree(Path::new(&repo_path), &repo, &branch_name)?;

    let branch = repo.find_branch(&branch_name, git2::BranchType::Local)
        .map_err(|e| format!("Rama no encontrada: {}", e))?;
    let ref_name = branch.get().name().ok_or("Nombre de referencia inválido")?.to_string();
    let obj = repo.revparse_single(&ref_name).map_err(|e| e.to_string())?;

    let mut checkout_opts = git2::build::CheckoutBuilder::new();
    checkout_opts.safe();
    repo.checkout_tree(&obj, Some(&mut checkout_opts))
        .map_err(|e| format!("Error en checkout: {}", e))?;
    repo.set_head(&ref_name).map_err(|e| format!("Error actualizando HEAD: {}", e))?;
    get_repo_info(&repo, false)
}

#[command]
pub fn create_branch(repo_path: String, branch_name: String, source_branch: Option<String>) -> Result<String, String> {
    log::info!("Creando rama: {} en {}", branch_name, repo_path);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    
    let target_commit = if let Some(src) = source_branch {
        let src_branch = repo.find_branch(&src, git2::BranchType::Local)
            .map_err(|e| format!("Rama de origen no encontrada: {}", e))?;
        src_branch.get().peel_to_commit().map_err(|e| e.to_string())?
    } else {
        let head = repo.head().map_err(|e| format!("No se pudo obtener HEAD: {}", e))?;
        head.peel_to_commit().map_err(|e| e.to_string())?
    };

    repo.branch(&branch_name, &target_commit, false).map_err(|e| e.to_string())?;
    Ok(format!("Rama '{}' creada con éxito", branch_name))
}

#[command]
pub fn delete_branch(repo_path: String, branch_name: String) -> Result<String, String> {
    log::info!("Eliminando rama: {} en {}", branch_name, repo_path);
    let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
    let mut branch = repo.find_branch(&branch_name, git2::BranchType::Local).map_err(|e| e.to_string())?;
    branch.delete().map_err(|e| e.to_string())?;
    Ok(format!("Rama '{}' eliminada con éxito", branch_name))
}

#[command]
pub fn checkout_remote_branch(repo_path: String, branch_name: String) -> Result<String, String> {
    log::info!("Creando tracking local para rama remota: {} en {}", branch_name, repo_path);
    let output = create_git_command()
        .args(["checkout", "-t", &branch_name])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
        
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!("Error al hacer checkout remoto:\n{}\n{}", stdout, stderr))
    }
}

// ─── History ──────────────────────────────────────────────────────────────────

#[derive(serde::Serialize, Debug)]
pub struct CommitInfoWithTimestamp {
    pub id: String,
    pub message: String,
    pub author: String,
    pub timestamp: i64,
}

#[command]
pub async fn get_commit_history_with_timestamp(repo_path: String, page: Option<usize>, per_page: Option<usize>) -> Result<Vec<CommitInfoWithTimestamp>, String> {
    let per_page = per_page.unwrap_or(300);
    let page = page.unwrap_or(0);
    let skip = page * per_page;

    tauri::async_runtime::spawn_blocking(move || {
        let repo = Repository::open(&repo_path).map_err(|e| e.to_string())?;
        let mut revwalk = repo.revwalk().map_err(|e| e.to_string())?;

        if revwalk.push_head().is_err() {
            return Ok(Vec::new());
        }

        revwalk.set_sorting(git2::Sort::TIME).map_err(|e| e.to_string())?;

        let mut history = Vec::with_capacity(per_page);
        let mut count = 0usize;

        for oid_result in revwalk {
            if let Ok(oid) = oid_result {
                if count < skip {
                    count += 1;
                    continue;
                }
                if history.len() >= per_page {
                    break;
                }
                if let Ok(commit) = repo.find_commit(oid) {
                    history.push(CommitInfoWithTimestamp {
                        id: oid.to_string(),
                        message: commit.message().unwrap_or("").trim().to_string(),
                        author: commit.author().name().unwrap_or("Unknown").to_string(),
                        timestamp: commit.time().seconds(),
                    });
                }
                count += 1;
            }
        }

        Ok(history)
    })
    .await
    .map_err(|e| format!("Error en hilo secundario: {}", e))?
}

#[command]
pub fn merge_branches(repo_path: String, branch_name: String) -> Result<String, String> {
    log::info!("Fusionando rama {} en actual", branch_name);
    let output = create_git_command()
        .args(["merge", &branch_name])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!("Error en merge:\n{}\n{}", stdout, stderr))
    }
}

#[command]
pub fn rebase_branches(repo_path: String, branch_name: String) -> Result<String, String> {
    log::info!("Haciendo rebase sobre la rama {}", branch_name);
    let output = create_git_command()
        .args(["rebase", &branch_name])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!("Error en rebase:\n{}\n{}", stdout, stderr))
    }
}

#[command]
pub fn cherry_pick_commit(repo_path: String, commit_id: String) -> Result<String, String> {
    log::info!("Aplicando cherry-pick del commit {}", commit_id);
    
    let git_dir = format!("{}/.git", repo_path);
    if std::path::Path::new(&format!("{}/CHERRY_PICK_HEAD", git_dir)).exists() {
        return Err("CHERRY_PICK_IN_PROGRESS: Ya hay un cherry-pick en curso. Resuelve los conflictos o aborta primero.".to_string());
    }
    
    let output = create_git_command()
        .args(["cherry-pick", &commit_id])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    
    if output.status.success() {
        Ok(stdout)
    } else {
        // Caso especial: el commit ya fue aplicado previamente → cherry-pick queda vacío.
        // Git deja CHERRY_PICK_HEAD pero no hay conflictos reales; la solución es --skip.
        if stderr.contains("cherry-pick is now empty") || stderr.contains("allow-empty") {
            log::info!("cherry-pick resultó vacío (commit ya aplicado), ejecutando --skip automáticamente");
            let _ = create_git_command()
                .args(["cherry-pick", "--skip"])
                .current_dir(&repo_path)
                .output();
            return Err(format!("CHERRY_PICK_EMPTY: El commit ya estaba aplicado en esta rama, se omitió automáticamente."));
        }

        // Caso normal: conflictos reales de merge.
        if stderr.contains("CONFLICT") || stdout.contains("CONFLICT") {
            let status_output = create_git_command()
                .args(["status", "--porcelain"])
                .current_dir(&repo_path)
                .output()
                .map_err(|e| e.to_string())?;

            let status_output = String::from_utf8_lossy(&status_output.stdout);
            let conflicted_files: Vec<&str> = status_output
                .lines()
                .filter(|line| {
                    if line.len() < 2 { return false; }
                    let xy = &line[..2];
                    matches!(xy, "UU" | "AA" | "DD" | "AU" | "UA" | "DU" | "UD")
                })
                .map(|line| {
                    if line.len() > 3 { line[3..].trim() } else { line }
                })
                .collect();

            if !conflicted_files.is_empty() {
                return Err(format!("CONFLICT: Cherry-pick generó conflictos en los siguientes archivos:\n{}", conflicted_files.join("\n")));
            }
            Err(format!("CONFLICT: Error en cherry-pick:\n{}", stderr))
        } else {
            Err(format!("Error en cherry-pick:\n{}", stderr))
        }
    }
}

// ─── Conflict Recovery ────────────────────────────────────────────────────────

#[command]
pub fn get_commit_branches(repo_path: String, commit_id: String) -> Result<Vec<String>, String> {
    log::info!("Buscando ramas que contienen el commit {} en: {}", commit_id, repo_path);
    let output = create_git_command()
        .args(["branch", "--contains", &commit_id, "--format=%(refname:short)"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error buscando ramas del commit: {}", e))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        let branches: Vec<String> = stdout
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        Ok(branches)
    } else {
        Err(format!("Error en git branch --contains:\n{}", stderr))
    }
}

#[command]
pub fn rebase_continue(repo_path: String) -> Result<String, String> {
    log::info!("Continuando rebase en: {}", repo_path);
    let add_output = create_git_command()
        .args(["add", "-A"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    if !add_output.status.success() {
        let stderr = String::from_utf8_lossy(&add_output.stderr).to_string();
        return Err(format!("Error al preparar archivos: {}", stderr));
    }
    let output = create_git_command()
        .args(["rebase", "--continue"])
        .env("GIT_EDITOR", "true")
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!("Error al continuar rebase:\n{}\n{}", stdout, stderr))
    }
}

#[command]
pub fn rebase_abort(repo_path: String) -> Result<String, String> {
    log::info!("Abortando rebase en: {}", repo_path);
    let output = create_git_command()
        .args(["rebase", "--abort"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!("Error al abortar rebase:\n{}\n{}", stdout, stderr))
    }
}

#[command]
pub fn merge_abort(repo_path: String) -> Result<String, String> {
    log::info!("Abortando merge en: {}", repo_path);
    let output = create_git_command()
        .args(["merge", "--abort"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!("Error al abortar merge:\n{}\n{}", stdout, stderr))
    }
}

#[command]
pub fn cherry_pick_continue(repo_path: String) -> Result<String, String> {
    log::info!("Continuando cherry-pick en: {}", repo_path);
    let add_output = create_git_command()
        .args(["add", "-A"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    if !add_output.status.success() {
        let stderr = String::from_utf8_lossy(&add_output.stderr).to_string();
        return Err(format!("Error al preparar archivos: {}", stderr));
    }
    let output = create_git_command()
        .args(["cherry-pick", "--continue"])
        .env("GIT_EDITOR", "true")
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        // Cherry-pick quedó vacío tras resolver (el archivo quedó igual al destino).
        // Se auto-salta, igual que hace cherry_pick_commit con commits ya aplicados.
        if stderr.contains("cherry-pick is now empty") || stderr.contains("allow-empty") {
            log::info!("cherry-pick --continue resultó vacío tras resolver, ejecutando --skip automáticamente");
            let _ = create_git_command()
                .args(["cherry-pick", "--skip"])
                .current_dir(&repo_path)
                .output();
            return Err(format!("CHERRY_PICK_EMPTY: El commit no tiene cambios nuevos tras resolver el conflicto. El cherry-pick fue omitido automáticamente."));
        }
        Err(format!("Error al continuar cherry-pick:\n{}\n{}", stdout, stderr))
    }
}

#[command]
pub fn cherry_pick_abort(repo_path: String) -> Result<String, String> {
    log::info!("Abortando cherry-pick en: {}", repo_path);
    let output = create_git_command()
        .args(["cherry-pick", "--abort"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!("Error al abortar cherry-pick:\n{}\n{}", stdout, stderr))
    }
}

// ─── Squash ───────────────────────────────────────────────────────────────────

#[command]
pub fn squash_commits(repo_path: String, count: usize, message: String) -> Result<String, String> {
    log::info!("Squashing los últimos {} commits con mensaje: {}", count, message);
    if count < 2 {
        return Err("Se necesitan al menos 2 commits para hacer squash".to_string());
    }
    
    let reset_arg = format!("HEAD~{}", count);
    let output = create_git_command()
        .args(["reset", "--soft", &reset_arg])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
        
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(format!("Error en reset para squash:\n{}", stderr));
    }
    
    let commit_output = create_git_command()
        .args(["commit", "-m", &message])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| e.to_string())?;
        
    if commit_output.status.success() {
        Ok("Squash realizado con éxito".to_string())
    } else {
        let stderr = String::from_utf8_lossy(&commit_output.stderr).to_string();
        Err(format!("Error al crear commit de squash:\n{}", stderr))
    }
}

#[command]
pub fn fetch_remote_branches(repo_path: String) -> Result<String, String> {
    log::info!("Actualizando ramas remotas en: {}", repo_path);
    
    let output = create_git_command()
        .args(["fetch", "--all", "--prune"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error al hacer fetch: {}", e))?;
    
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    
    if output.status.success() {
        log::info!("Fetch completado exitosamente");
        Ok(stdout)
    } else {
        Err(format!("Error en fetch: {}", stderr))
    }
}

// ─── File History ────────────────────────────────────────────────────────────

#[derive(serde::Serialize, Debug)]
pub struct FileHistoryEntry {
    pub commit_id: String,
    pub message: String,
    pub author: String,
    pub timestamp: i64,
}

#[command]
pub async fn get_file_history(repo_path: String, file_path: String) -> Result<Vec<FileHistoryEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Obteniendo historial del archivo: {}", file_path);
        let output = create_git_command()
            .args(["log", "--follow", "--format=%H|%s|%an|%ct", "--", &file_path])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando git log: {}", e))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Error al obtener historial del archivo: {}", stderr));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut history = Vec::new();
        for line in stdout.lines() {
            let parts: Vec<&str> = line.splitn(4, '|').collect();
            if parts.len() == 4 {
                if let Ok(timestamp) = parts[3].trim().parse::<i64>() {
                    history.push(FileHistoryEntry {
                        commit_id: parts[0].to_string(),
                        message: parts[1].to_string(),
                        author: parts[2].to_string(),
                        timestamp,
                    });
                }
            }
        }
        log::info!("Se encontraron {} commits para el archivo {}", history.len(), file_path);
        Ok(history)
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

// ─── Stash Operations ──────────────────────────────────────────────────────────

#[derive(serde::Serialize, Debug)]
pub struct StashInfo {
    pub index: usize,
    pub id: String,
    pub name: String,
    pub message: String,
}

#[command]
pub fn get_stash_list(repo_path: String) -> Result<Vec<StashInfo>, String> {
    log::debug!("Obteniendo lista de stash en: {}", repo_path);
    let output = create_git_command()
        .args(["stash", "list", "--format=%gd|%gs"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error ejecutando git stash list: {}", e))?;
        
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(format!("Error al listar stash: {}", stderr));
    }
    
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut stashes = Vec::new();
    for (index, line) in stdout.lines().enumerate() {
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() >= 2 {
            let gd = parts[0].to_string();
            let gs = parts[1..].join("|");
            stashes.push(StashInfo {
                index,
                id: gd.clone(),
                name: gd,
                message: gs,
            });
        }
    }
    Ok(stashes)
}

#[command]
pub fn get_stash_diff(repo_path: String, stash_index: usize) -> Result<Vec<FileDiffInfo>, String> {
    log::info!("Obteniendo diff del stash: stash@{{{}}}", stash_index);
    let diff_output = create_git_command()
        .args(["stash", "show", "-p", &format!("stash@{{{}}}", stash_index)])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error ejecutando git stash show: {}", e))?;

    if !diff_output.status.success() {
        let stderr = String::from_utf8_lossy(&diff_output.stderr).to_string();
        return Err(format!("Error al obtener diff del stash: {}", stderr));
    }

    let diff_content = String::from_utf8_lossy(&diff_output.stdout);
    let mut result = Vec::new();
    let mut current_file = String::new();
    let mut current_diff = String::new();
    let mut additions = 0i32;
    let mut deletions = 0i32;

    for line in diff_content.lines() {
        if line.starts_with("diff --git ") {
            if !current_file.is_empty() {
                result.push(FileDiffInfo {
                    path: current_file.clone(),
                    diff: current_diff.clone(),
                    additions,
                    deletions,
                });
            }
            current_diff.clear();
            additions = 0;
            deletions = 0;

            let path_part = &line["diff --git ".len()..];
            if path_part.starts_with('"') {
                if let Some(_end_quote) = path_part[1..].find('"') {
                    let b_path_marker = format!("\" \"b/");
                    if let Some(b_idx) = path_part.find(&b_path_marker) {
                        let b_start = b_idx + b_path_marker.len() - 2;
                        if let Some(b_end) = path_part[b_start + 1..].find('"') {
                            current_file = path_part[b_start + 2..b_start + 1 + b_end].to_string();
                        }
                    }
                }
            } else {
                if let Some(b_idx) = path_part.rfind(" b/") {
                    current_file = path_part[b_idx + 3..].to_string();
                } else {
                    current_file = path_part.to_string();
                }
            }

            current_diff.push_str(line);
            current_diff.push('\n');
        } else {
            if !current_file.is_empty() {
                if line.starts_with('+') && !line.starts_with("+++") {
                    additions += 1;
                } else if line.starts_with('-') && !line.starts_with("---") {
                    deletions += 1;
                }
                current_diff.push_str(line);
                current_diff.push('\n');
            }
        }
    }

    if !current_file.is_empty() {
        result.push(FileDiffInfo {
            path: current_file,
            diff: current_diff,
            additions,
            deletions,
        });
    }

    log::info!("Stash diff: {} archivos modificados", result.len());
    Ok(result)
}

#[command]
pub fn save_stash(
    repo_path: String,
    message: Option<String>,
    include_untracked: bool,
    files: Option<Vec<String>>
) -> Result<String, String> {
    log::info!("Guardando stash en: {} (untracked: {})", repo_path, include_untracked);
    let mut args = vec!["stash".to_string(), "push".to_string()];
    
    if include_untracked {
        args.push("-u".to_string());
    }
    
    if let Some(msg) = message {
        if !msg.trim().is_empty() {
            args.push("-m".to_string());
            args.push(msg.trim().to_string());
        }
    }
    
    if let Some(f_list) = files {
        if !f_list.is_empty() {
            args.push("--".to_string());
            for f in f_list {
                args.push(f);
            }
        }
    }
    
    let output = create_git_command()
        .args(&args)
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error ejecutando git stash push: {}", e))?;
        
    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        if stdout.contains("No local changes to save") {
            Err("No hay cambios locales para guardar en el stash".to_string())
        } else {
            Ok("Stash guardado exitosamente".to_string())
        }
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Err(format!("Error al crear stash:\n{}", stderr))
    }
}

#[command]
pub fn apply_stash(repo_path: String, stash_id: String) -> Result<String, String> {
    log::info!("Aplicando stash {} en: {}", stash_id, repo_path);
    let output = create_git_command()
        .args(["stash", "apply", &stash_id])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error ejecutando git stash apply: {}", e))?;
        
    if output.status.success() {
        Ok("Stash aplicado con éxito".to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Err(format!("Error al aplicar stash:\n{}", stderr))
    }
}

#[command]
pub fn pop_stash(repo_path: String, stash_id: String) -> Result<String, String> {
    log::info!("Haciendo pop de stash {} en: {}", stash_id, repo_path);
    let output = create_git_command()
        .args(["stash", "pop", &stash_id])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error ejecutando git stash pop: {}", e))?;
        
    if output.status.success() {
        Ok("Stash aplicado y eliminado con éxito".to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Err(format!("Error al hacer pop de stash:\n{}", stderr))
    }
}

#[command]
pub fn drop_stash(repo_path: String, stash_id: String) -> Result<String, String> {
    log::info!("Eliminando stash {} en: {}", stash_id, repo_path);
    let output = create_git_command()
        .args(["stash", "drop", &stash_id])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error ejecutando git stash drop: {}", e))?;
        
    if output.status.success() {
        Ok("Stash eliminado con éxito".to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Err(format!("Error al eliminar stash:\n{}", stderr))
    }
}

#[command]
pub fn clear_all_stashes(repo_path: String) -> Result<String, String> {
    log::warn!("Eliminando TODOS los stashes en: {}", repo_path);
    let output = create_git_command()
        .args(["stash", "clear"])
        .current_dir(&repo_path)
        .output()
        .map_err(|e| format!("Error ejecutando git stash clear: {}", e))?;

    if output.status.success() {
        Ok("Todos los stashes han sido eliminados".to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        Err(format!("Error al limpiar stashes:\n{}", stderr))
    }
}

#[command]
pub async fn git_status_remote(repo_path: String, branch_name: String) -> Result<GitRemoteStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::debug!("Obteniendo estado remoto para branch {} en: {}", branch_name, repo_path);
        
        // Verificar si existe algún remoto configurado
        let remote_check = create_git_command()
            .args(["remote"])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error verificando remotos: {}", e))?;
        
        let has_remote = !String::from_utf8_lossy(&remote_check.stdout).trim().is_empty();
        
        if !has_remote {
            log::debug!("No hay remotos configurados en el repositorio");
            return Ok(GitRemoteStatus {
                ahead: 0,
                behind: 0,
                has_remote: false,
                has_upstream: false,
            });
        }
        
        // Verificar si la rama tiene upstream configurado
        let upstream_check = create_git_command()
            .args(["rev-parse", "--abbrev-ref", &format!("{0}@{{u}}", branch_name)])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error verificando upstream: {}", e))?;
        
        if !upstream_check.status.success() {
            log::debug!("La rama {} no tiene upstream configurado", branch_name);
            return Ok(GitRemoteStatus {
                ahead: 0,
                behind: 0,
                has_remote: true,
                has_upstream: false,
            });
        }
        
        // Obtener la diferencia entre local y remoto usando rev-list
        // El formato de salida de rev-list --count --left-right es: "<ahead>\t<behind>"
        let diff_output = create_git_command()
            .args(["rev-list", "--count", "--left-right", &format!("{}...{}@{{u}}", branch_name, branch_name)])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error obteniendo diferencia de commits: {}", e))?;
        
        let output_str = String::from_utf8_lossy(&diff_output.stdout);
        let parts: Vec<&str> = output_str.trim().split('\t').collect();
        
        let (ahead, behind) = if parts.len() >= 2 {
            let ahead_str = parts[0].trim_start_matches('<').trim();
            let behind_str = parts[1].trim_start_matches('>').trim();
            (
                ahead_str.parse::<i32>().unwrap_or(0),
                behind_str.parse::<i32>().unwrap_or(0),
            )
        } else {
            (0, 0)
        };
        
        log::debug!("Estado remoto - ahead: {}, behind: {}", ahead, behind);
        
        Ok(GitRemoteStatus {
            ahead,
            behind,
            has_remote: true,
            has_upstream: true,
        })
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

#[derive(serde::Serialize, Debug)]
pub struct BranchRemoteStatus {
    pub ahead: i32,
    pub behind: i32,
    pub has_remote: bool,
}

#[command]
pub async fn get_branch_remote_status(repo_path: String, branch_name: String) -> Result<BranchRemoteStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::debug!("Obteniendo estado remoto de {} vs origin/{} en: {}", branch_name, branch_name, repo_path);

        let fetch_output = create_git_command()
            .args(["fetch", "origin", &branch_name])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error al hacer fetch: {}", e))?;
        if !fetch_output.status.success() {
            log::warn!("No se pudo hacer fetch de origin/{}", branch_name);
        }

        let remote_check = create_git_command()
            .args(["remote"])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error verificando remotos: {}", e))?;

        let has_remote = !String::from_utf8_lossy(&remote_check.stdout).trim().is_empty();
        if !has_remote {
            return Ok(BranchRemoteStatus { ahead: 0, behind: 0, has_remote: false });
        }

        let remote_ref = format!("origin/{}", branch_name);
        let ref_check = create_git_command()
            .args(["rev-parse", "--verify", "--quiet", &remote_ref])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error verificando referencia remota: {}", e))?;

        if !ref_check.status.success() {
            return Ok(BranchRemoteStatus { ahead: 0, behind: 0, has_remote: true });
        }

        let local_exists = create_git_command()
            .args(["rev-parse", "--verify", "--quiet", branch_name.as_str()])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error verificando rama local: {}", e))?;

        if !local_exists.status.success() {
            return Ok(BranchRemoteStatus { ahead: 0, behind: 0, has_remote: true });
        }

        let diff_output = create_git_command()
            .args(["rev-list", "--count", "--left-right", &format!("{}...{}", branch_name, remote_ref)])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error obteniendo diferencia de commits: {}", e))?;

        let output_str = String::from_utf8_lossy(&diff_output.stdout);
        let parts: Vec<&str> = output_str.trim().split('\t').collect();

        let (ahead, behind) = if parts.len() >= 2 {
            (
                parts[0].trim().parse::<i32>().unwrap_or(0),
                parts[1].trim().parse::<i32>().unwrap_or(0),
            )
        } else {
            (0, 0)
        };

        log::debug!("Estado {} vs remoto - ahead: {}, behind: {}", branch_name, ahead, behind);

        Ok(BranchRemoteStatus { ahead, behind, has_remote: true })
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

#[derive(serde::Serialize, Debug)]
pub struct SyncBranchResult {
    pub message: String,
    pub temp_branch: Option<String>,
}

#[command]
pub async fn sync_branch_from_remote(repo_path: String, branch_name: String) -> Result<SyncBranchResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Sincronizando rama {} desde el remoto en: {}", branch_name, repo_path);

        let current_branch = create_git_command()
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error obteniendo rama actual: {}", e))?;
        let current = String::from_utf8_lossy(&current_branch.stdout).trim().to_string();

        let fetch_output = create_git_command()
            .args(["fetch", "--all", "--prune"])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error al hacer fetch: {}", e))?;
        if !fetch_output.status.success() {
            let stderr = String::from_utf8_lossy(&fetch_output.stderr).to_string();
            return Err(format!("Error en fetch: {}", stderr));
        }

        let remote_ref = format!("origin/{}", branch_name);
        let ref_check = create_git_command()
            .args(["rev-parse", "--verify", "--quiet", &remote_ref])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error verificando referencia remota: {}", e))?;
        if !ref_check.status.success() {
            return Err(format!("No existe la rama remota '{}' en origin.", branch_name));
        }

        let mut temp_branch: Option<String> = None;

        if current == branch_name {
            let status_output = create_git_command()
                .args(["status", "--porcelain"])
                .current_dir(&repo_path)
                .output()
                .map_err(|e| format!("Error verificando estado del working tree: {}", e))?;
            let status = String::from_utf8_lossy(&status_output.stdout);
            if !status.trim().is_empty() {
                return Err("DIRTY_WORKING_TREE: Tienes cambios sin confirmar. Confírmalos o guárdalos en stash antes de sincronizar la rama activa.".to_string());
            }

            let suffix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| (d.as_millis() % 10000) as u32)
                .unwrap_or(0);
            let temp_name = format!("{}-sync-tmp-{}", branch_name, suffix);
            temp_branch = Some(temp_name.clone());

            let create_temp = create_git_command()
                .args(["branch", &temp_name])
                .current_dir(&repo_path)
                .output()
                .map_err(|e| format!("Error creando rama temporal: {}", e))?;
            if !create_temp.status.success() {
                let stderr = String::from_utf8_lossy(&create_temp.stderr).to_string();
                return Err(format!("Error al crear la rama temporal '{}': {}", temp_name, stderr));
            }

            let checkout_temp = create_git_command()
                .args(["checkout", &temp_name])
                .current_dir(&repo_path)
                .output()
                .map_err(|e| format!("Error cambiando a rama temporal: {}", e))?;
            if !checkout_temp.status.success() {
                let stderr = String::from_utf8_lossy(&checkout_temp.stderr).to_string();
                return Err(format!("Error al cambiar a la rama temporal '{}': {}", temp_name, stderr));
            }
            log::info!("Rama temporal '{}' creada y checkout realizado", temp_name);
        }

        let local_exists = create_git_command()
            .args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{}", branch_name)])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error verificando rama local: {}", e))?;

        if local_exists.status.success() {
            let delete_output = create_git_command()
                .args(["branch", "-D", &branch_name])
                .current_dir(&repo_path)
                .output()
                .map_err(|e| format!("Error eliminando rama local: {}", e))?;
            if !delete_output.status.success() {
                let stderr = String::from_utf8_lossy(&delete_output.stderr).to_string();
                return Err(format!("Error al eliminar la rama local '{}': {}", branch_name, stderr));
            }
            log::info!("Rama local '{}' eliminada", branch_name);
        }

        let create_output = create_git_command()
            .args(["branch", &branch_name, &remote_ref])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error creando rama desde remoto: {}", e))?;
        if !create_output.status.success() {
            let stderr = String::from_utf8_lossy(&create_output.stderr).to_string();
            return Err(format!("Error al crear la rama '{}' desde '{}': {}", branch_name, remote_ref, stderr));
        }

        if let Some(temp) = &temp_branch {
            let checkout_back = create_git_command()
                .args(["checkout", &branch_name])
                .current_dir(&repo_path)
                .output()
                .map_err(|e| format!("Error volviendo a la rama '{}': {}", branch_name, e))?;
            if !checkout_back.status.success() {
                let stderr = String::from_utf8_lossy(&checkout_back.stderr).to_string();
                return Err(format!("Error al volver a la rama '{}': {}", branch_name, stderr));
            }
            log::info!("Vuelto a la rama '{}', temporal '{}' pendiente de borrado", branch_name, temp);
        }

        Ok(SyncBranchResult {
            message: format!("Rama '{}' sincronizada con '{}'.", branch_name, remote_ref),
            temp_branch,
        })
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

#[command]
pub async fn pull_branch(repo_path: String, branch_name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Haciendo pull de la rama {} en {}", branch_name, repo_path);
        
        let output = create_git_command()
            .args(["pull", "origin", &branch_name])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando git pull: {}", e))?;
            
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        
        if output.status.success() {
            Ok(stdout)
        } else {
            Err(format!("Error en git pull:\n{}\n{}", stdout, stderr))
        }
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

// ─── Compare Branches ───────────────────────────────────────

#[derive(serde::Serialize, Debug)]
pub struct BranchComparison {
    pub base_branch: String,
    pub target_branch: String,
    pub ahead: i32,
    pub behind: i32,
    pub base_commits: Vec<CommitInfoWithTimestamp>,
    pub target_commits: Vec<CommitInfoWithTimestamp>,
}

#[command]
pub async fn compare_branches(repo_path: String, base_branch: String, target_branch: String) -> Result<BranchComparison, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Comparando {}...{}", base_branch, target_branch);

        let ahead_behind = create_git_command()
            .args(["rev-list", "--count", "--left-right", &format!("{}...{}", base_branch, target_branch)])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando rev-list: {}", e))?;

        let (ahead, behind) = if ahead_behind.status.success() {
            let out = String::from_utf8_lossy(&ahead_behind.stdout);
            let parts: Vec<&str> = out.trim().split('\t').collect();
            if parts.len() >= 2 {
                (parts[0].parse::<i32>().unwrap_or(0), parts[1].parse::<i32>().unwrap_or(0))
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        };

        let get_commits = |range: &str| -> Result<Vec<CommitInfoWithTimestamp>, String> {
            let output = create_git_command()
                .args(["log", "--format=%H|%s|%an|%ct", range])
                .current_dir(&repo_path)
                .output()
                .map_err(|e| format!("Error ejecutando git log: {}", e))?;

            if !output.status.success() {
                return Ok(Vec::new());
            }

            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut commits = Vec::new();
            for line in stdout.lines() {
                let parts: Vec<&str> = line.splitn(4, '|').collect();
                if parts.len() == 4 {
                    if let Ok(ts) = parts[3].trim().parse::<i64>() {
                        commits.push(CommitInfoWithTimestamp {
                            id: parts[0].to_string(),
                            message: parts[1].to_string(),
                            author: parts[2].to_string(),
                            timestamp: ts,
                        });
                    }
                }
            }
            Ok(commits)
        };

        let base_commits = get_commits(&format!("{}..{}", target_branch, base_branch))?;
        let target_commits = get_commits(&format!("{}..{}", base_branch, target_branch))?;

        log::info!("Comparación: base={} ahead={}, target={} behind={}", base_branch, ahead, target_branch, behind);

        Ok(BranchComparison {
            base_branch,
            target_branch,
            ahead,
            behind,
            base_commits,
            target_commits,
        })
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

// ─── Tags ───────────────────────────────────────────────────────────────────

#[derive(serde::Serialize, Debug)]
pub struct TagInfo {
    pub name: String,
    pub commit_id: String,
    pub message: String,
}

#[command]
pub async fn list_tags(repo_path: String) -> Result<Vec<TagInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Listando tags en: {}", repo_path);
        
        let output = create_git_command()
            .args(["tag", "-l", "--sort=-creatordate"])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando git tag: {}", e))?;
        
        let stdout = String::from_utf8_lossy(&output.stdout);
        let tags: Vec<TagInfo> = stdout.lines()
            .filter(|l| !l.is_empty())
            .map(|name| {
                let info = get_tag_info(&repo_path, name);
                TagInfo {
                    name: name.to_string(),
                    commit_id: info.0,
                    message: info.1,
                }
            })
            .collect();
        
        Ok(tags)
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

fn get_tag_info(repo_path: &str, tag_name: &str) -> (String, String) {
    let commit_id = create_git_command()
        .args(["rev-list", "-1", tag_name])
        .current_dir(repo_path)
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
            } else { None }
        })
        .unwrap_or_default();
    
    let message = create_git_command()
        .args(["tag", "-l", "--format=%(contents)", tag_name])
        .current_dir(repo_path)
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if s.is_empty() { None } else { Some(s) }
            } else { None }
        })
        .unwrap_or_default();
    
    (commit_id, message)
}

#[command]
pub async fn create_tag(repo_path: String, tag_name: String, message: Option<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Creando tag {} en: {}", tag_name, repo_path);
        
        let mut cmd = create_git_command();
        cmd.args(["tag"]);
        if let Some(msg) = &message {
            cmd.args(["-a", &tag_name, "-m", msg]);
        } else {
            cmd.arg(&tag_name);
        }
        cmd.current_dir(&repo_path);
        
        let output = cmd.output()
            .map_err(|e| format!("Error ejecutando git tag: {}", e))?;
        
        if output.status.success() {
            Ok(format!("Tag '{}' creado correctamente", tag_name))
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!("Error al crear tag: {}", stderr))
        }
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

#[command]
pub async fn get_last_commit_message(repo_path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let repo = Repository::open(&repo_path).map_err(|e| format!("Error abriendo repo: {}", e))?;
        let head = repo.head().map_err(|_| "No hay commits todavía".to_string())?;
        let commit = head.peel_to_commit().map_err(|e| format!("Error obteniendo commit: {}", e))?;
        Ok(commit.message().unwrap_or_default().trim_end().to_string())
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

#[command]
pub async fn delete_tag(repo_path: String, tag_name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Eliminando tag {} en: {}", tag_name, repo_path);
        
        let output = create_git_command()
            .args(["tag", "-d", &tag_name])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando git tag -d: {}", e))?;
        
        if output.status.success() {
            Ok(format!("Tag '{}' eliminado correctamente", tag_name))
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!("Error al eliminar tag: {}", stderr))
        }
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}

#[command]
pub async fn push_tag(repo_path: String, tag_name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        log::info!("Subiendo tag {} en: {}", tag_name, repo_path);
        
        let output = create_git_command()
            .args(["push", "origin", &tag_name])
            .current_dir(&repo_path)
            .output()
            .map_err(|e| format!("Error ejecutando git push: {}", e))?;
        
        if output.status.success() {
            Ok(format!("Tag '{}' subido correctamente", tag_name))
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(format!("Error al subir tag: {}", stderr))
        }
    })
    .await
    .map_err(|e| format!("Error de ejecución en hilo secundario: {}", e))?
}