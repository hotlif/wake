//! Run-wide lifecycle stays in the test owner, with a fresh realm for every run.
use super::*;

pub(super) struct RunLifecycle {
    root: PathBuf,
    config: wake_config::Test,
    runtime: Option<JsRuntime>,
    initialized: bool,
    finished: bool,
    watch_paths: BTreeSet<PathBuf>,
}

impl RunLifecycle {
    pub(super) fn new(root: &Path, config: &wake_config::Test, selected: bool) -> Self {
        Self {
            root: root.to_path_buf(),
            config: config.clone(),
            runtime: (selected
                && (!config.global_setup.is_empty() || !config.global_teardown.is_empty()))
            .then(JsRuntime::new),
            initialized: false,
            finished: false,
            watch_paths: BTreeSet::new(),
        }
    }

    pub(super) fn setup(
        &mut self,
        cancellation: &TestCancellationToken,
        diagnostics: &mut Vec<TestDiagnostic>,
    ) -> bool {
        if self.runtime.is_none() {
            return true;
        }
        for (index, module) in self.config.global_setup.clone().iter().enumerate() {
            if let Err(message) = self.invoke(module, "setup", index, cancellation) {
                self.diagnostic(module, message, diagnostics);
                return false;
            }
        }
        true
    }

    pub(super) fn finish(&mut self, diagnostics: &mut Vec<TestDiagnostic>) {
        if self.finished {
            return;
        }
        self.finished = true;
        if self.runtime.is_none() {
            return;
        }
        // Cancellation must not prevent cleanup; each call still has its own VM deadline.
        for (index, module) in self.config.global_teardown.clone().iter().enumerate().rev() {
            if let Err(message) =
                self.invoke(module, "teardown", index, &TestCancellationToken::default())
            {
                self.diagnostic(module, message, diagnostics);
            }
        }
        if self.initialized {
            let runtime = self.runtime.as_mut().expect("active lifecycle has a realm");
            let _ = runtime.execute_commonjs_and_read(
                &self.root.join(".wake-test-global-close.ts"),
                "",
                "",
                "globalThis.__wakeCloseLifecycle()",
                "''",
            );
        }
    }

    pub(super) fn watch_paths(&self) -> BTreeSet<PathBuf> {
        self.watch_paths.clone()
    }

    fn diagnostic(&self, module: &str, message: String, diagnostics: &mut Vec<TestDiagnostic>) {
        diagnostics.push(TestDiagnostic {
            severity: DiagnosticSeverity::Error,
            code: "WAKE_TEST_LIFECYCLE".into(),
            message,
            path: Some(normalize_path(&self.root.join(module))),
            location: None,
            notes: Vec::new(),
        });
    }

    fn compile_phase(
        &mut self,
        entry: &Path,
        source: &str,
        cancellation: &TestCancellationToken,
    ) -> Result<CompiledCommonJsModuleGraph, String> {
        let graph = compile_commonjs_module_graph_interruptible(entry, source, &|| {
            cancellation.is_cancelled()
        })
        .map_err(|error| {
            self.watch_paths
                .extend(error.recovery_watch_paths().iter().cloned());
            error.to_string()
        })?
        .ok_or_else(|| "Global lifecycle was cancelled".to_string())?;
        self.watch_paths.extend(
            graph
                .module_graph()
                .modules
                .iter()
                .flat_map(|module| module.watch_paths.iter())
                .filter(|path| path.is_absolute())
                .cloned(),
        );
        Ok(graph)
    }

    // Loading the test kernel and DOM is framework work. A short hook deadline
    // must not interrupt it and leave teardown with a half-installed registry.
    fn bootstrap(&mut self, cancellation: &TestCancellationToken) -> Result<(), String> {
        let entry = self.root.join(".wake-test-global-bootstrap.ts");
        let graph =
            self.compile_phase(&entry, "import '@wake-internal/happy-dom';", cancellation)?;
        let prelude = format!(
            "{WAKE_TEST_RUNTIME}\nglobalThis.__wakeConfigureTest({});",
            serde_json::json!({
                "timeoutMs": self.config.timeout_ms,
                "networkMode": if self.config.network.mode == wake_config::TestNetworkMode::Allow {"allow"} else {"deny"},
                "networkAllowHosts": self.config.network.allow_hosts
            })
        );
        let compiled = emit_commonjs_graph_script(&graph, &entry, &prelude, "");
        let runtime = self.runtime.as_mut().expect("active lifecycle has a realm");
        runtime.set_execution_timeout(Duration::from_secs(30));
        let guard = RuntimeCancellationGuard::arm(runtime, cancellation);
        let result = runtime.execute_compiled_commonjs_graph_and_read(&compiled, "''");
        drop(guard);
        if let Err(error) = result {
            // Teardown may retry initialization after cancellation.
            self.runtime = Some(JsRuntime::new());
            return Err(error.to_string());
        }
        self.initialized = true;
        Ok(())
    }

    fn invoke(
        &mut self,
        module: &str,
        phase: &str,
        index: usize,
        cancellation: &TestCancellationToken,
    ) -> Result<(), String> {
        let module_path = self
            .root
            .join(module.replace("<rootDir>", &normalize_path(&self.root)));
        self.watch_paths.insert(module_path.clone());
        let entry = self
            .root
            .join(format!(".wake-test-global-{phase}-{index}.ts"));
        let source = format!(
            "import callback from {}; globalThis.__wakeLifecycleCallback = callback;",
            serde_json::to_string(&normalize_path(&module_path)).unwrap()
        );
        let graph = self.compile_phase(&entry, &source, cancellation)?;
        if !self.initialized {
            self.bootstrap(cancellation)?;
        }
        let completion = r#"
            globalThis.__wakeLifecycleResult = undefined;
            Promise.resolve(globalThis.__wakeEntryModulePromise).then(() =>
                globalThis.__wakeRunLifecyclePhase(globalThis.__wakeLifecycleCallback, $TIMEOUT)
            ).then(() => { globalThis.__wakeLifecycleResult = ''; }, error => {
                globalThis.__wakeLifecycleResult = String(error && error.stack || error);
            });
        "#
        .replace("$TIMEOUT", &self.config.timeout_ms.max(1).to_string());
        let compiled = emit_commonjs_graph_script(&graph, &entry, "", &completion);
        let runtime = self.runtime.as_mut().expect("active lifecycle has a realm");
        // The JS timer owns the hook deadline. Allow its finally block to pause
        // timers before the VM watchdog forcibly terminates a stuck isolate.
        let timeout = Duration::from_millis(self.config.timeout_ms.max(1));
        runtime.set_execution_timeout(timeout.saturating_add(Duration::from_millis(250)));
        let _guard = RuntimeCancellationGuard::arm(runtime, cancellation);
        let message = match runtime
            .execute_compiled_commonjs_graph_and_read(&compiled, "globalThis.__wakeLifecycleResult")
        {
            Ok(value) => value,
            Err(error) => {
                let _ = runtime.execute_commonjs_and_read(
                    &self.root.join(".wake-test-global-recovery.ts"),
                    "",
                    "",
                    "globalThis.__wakePauseLifecycle()",
                    "''",
                );
                return Err(error.to_string());
            }
        };
        if message.is_empty() {
            Ok(())
        } else {
            Err(message)
        }
    }
}

impl Drop for RunLifecycle {
    fn drop(&mut self) {
        // Also close resources if suite execution or reporting returns early with an infrastructure error.
        self.finish(&mut Vec::new());
    }
}
