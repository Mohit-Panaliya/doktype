use loco_rs::prelude::*;

fn file_arg(vars: &task::Vars, default: &str) -> String {
    vars.cli_arg("file")
        .map(str::to_string)
        .unwrap_or_else(|_| default.to_string())
}

fn default_config() -> String {
    std::env::var("DOKTYPE_CONFIG_FILE").unwrap_or_else(|_| "config/development.yaml".to_string())
}

fn lookup<'a>(root: &'a serde_yaml::Value, key: &str) -> Option<&'a serde_yaml::Value> {
    let mut node = root;
    for part in key.split('.') {
        node = node.get(part)?;
    }
    Some(node)
}

fn set_path(root: &mut serde_yaml::Value, key: &str, value: serde_yaml::Value) -> Result<()> {
    let parts: Vec<&str> = key.split('.').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        return Err(Error::string("key is empty"));
    }
    if !root.is_mapping() {
        *root = serde_yaml::Value::Mapping(serde_yaml::Mapping::new());
    }
    let mut node = root;
    for part in &parts[..parts.len() - 1] {
        let mapping = node
            .as_mapping_mut()
            .ok_or_else(|| Error::string(&format!("'{part}' is not a mapping")))?;
        node = mapping
            .entry(serde_yaml::Value::String(part.to_string()))
            .or_insert_with(|| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
    }
    let mapping = node
        .as_mapping_mut()
        .ok_or_else(|| Error::string("target is not a mapping"))?;
    mapping.insert(
        serde_yaml::Value::String(parts[parts.len() - 1].to_string()),
        value,
    );
    Ok(())
}

/// `bench set-config key value`: edit a YAML config file in place.
pub struct ConfigSet;
#[async_trait]
impl Task for ConfigSet {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "config:set".to_string(),
            detail: "Set a dotted key in a YAML config file (default config/development.yaml; override with file: or DOKTYPE_CONFIG_FILE). Values are parsed as YAML, so 5 is a number and true is a boolean.\nUsage:\ncargo run task config:set key:logger.level value:debug".to_string(),
        }
    }

    async fn run(&self, _app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let key = vars
            .cli_arg("key")
            .map_err(|_| Error::string("key is mandatory (e.g. key:logger.level)"))?;
        let raw = vars
            .cli_arg("value")
            .map_err(|_| Error::string("value is mandatory (e.g. value:debug)"))?;
        let file = file_arg(vars, &default_config());
        let text = std::fs::read_to_string(&file)
            .map_err(|err| Error::string(&format!("cannot read '{file}': {err}")))?;
        let mut root: serde_yaml::Value = serde_yaml::from_str(&text)
            .map_err(|err| Error::string(&format!("'{file}' is not valid YAML: {err}")))?;
        let value = serde_yaml::from_str::<serde_yaml::Value>(raw)
            .unwrap_or_else(|_| serde_yaml::Value::String(raw.to_string()));
        set_path(&mut root, key, value)?;
        let rendered = serde_yaml::to_string(&root)
            .map_err(|err| Error::string(&format!("cannot serialize YAML: {err}")))?;
        std::fs::write(&file, rendered)
            .map_err(|err| Error::string(&format!("cannot write '{file}': {err}")))?;
        println!("config: {key} = {raw} in {file}");
        Ok(())
    }
}

/// `bench get-config key`: read a dotted key, or dump the whole file.
pub struct ConfigGet;
#[async_trait]
impl Task for ConfigGet {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "config:get".to_string(),
            detail: "Read a dotted key from a YAML config file, or print the whole file when key is omitted.\nUsage:\ncargo run task config:get key:logger.level".to_string(),
        }
    }

    async fn run(&self, _app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let file = file_arg(vars, &default_config());
        let text = std::fs::read_to_string(&file)
            .map_err(|err| Error::string(&format!("cannot read '{file}': {err}")))?;
        let root: serde_yaml::Value = serde_yaml::from_str(&text)
            .map_err(|err| Error::string(&format!("'{file}' is not valid YAML: {err}")))?;
        match vars.cli_arg("key") {
            Ok(key) => {
                let value = lookup(&root, key)
                    .ok_or_else(|| Error::string(&format!("key '{key}' not found in {file}")))?;
                let rendered = serde_yaml::to_string(value)
                    .map_err(|err| Error::string(&format!("cannot serialize value: {err}")))?;
                print!("{}", rendered.trim_start_matches("---\n"));
                println!();
            }
            Err(_) => print!("{text}"),
        }
        Ok(())
    }
}

/// `bench --site S logs`: tail the server log without a shell.
pub struct Logs;
#[async_trait]
impl Task for Logs {
    fn task(&self) -> TaskInfo {
        TaskInfo {
            name: "logs".to_string(),
            detail: "Tail the server log (default logs/doktype.log, or DOKTYPE_LOG_FILE; file: overrides). lines: limits output, grep: keeps only matching lines.\nUsage:\ncargo run task logs lines:50 grep:ERROR".to_string(),
        }
    }

    async fn run(&self, _app_context: &AppContext, vars: &task::Vars) -> Result<()> {
        let default =
            std::env::var("DOKTYPE_LOG_FILE").unwrap_or_else(|_| "logs/doktype.log".to_string());
        let file = file_arg(vars, &default);
        let lines: usize = vars
            .cli_arg("lines")
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(100);
        let grep = vars.cli_arg("grep").ok().filter(|value| !value.is_empty());
        let text = std::fs::read_to_string(&file)
            .map_err(|err| Error::string(&format!("cannot read '{file}': {err}")))?;
        let all: Vec<&str> = text.lines().collect();
        let start = all.len().saturating_sub(lines);
        for line in &all[start..] {
            if let Some(pattern) = &grep {
                if !line.contains(pattern) {
                    continue;
                }
            }
            println!("{line}");
        }
        Ok(())
    }
}
