use std::ffi::OsString;
use std::path::PathBuf;
use voice_merge::{execute_with_progress, validate_name, Mode, Options, Stage};

#[derive(Clone, Copy)]
struct Language(usize);

impl Language {
    fn parse(value: &str) -> Option<Self> {
        ["en", "ru", "zh", "es", "fr", "pt"]
            .iter()
            .position(|&lang| lang == value)
            .map(Self)
    }
}

macro_rules! message {
    ($lang:expr, $key:ident) => {{
        let translations = match stringify!($key) {
            "usage" => [
                "Usage", "Использование", "用法", "Uso", "Utilisation", "Uso",
            ],
            "help" => [
                "Required options: --family higgs_tts --base FILE --adapter FILE_OR_DIR --output FOLDER --name NAME\nOptional: --scale -2..2 (default 1), --mode delta_f32|rankwise_f32|rounded_bf16_delta, --lang en|ru|zh|es|fr|pt, --overwrite, --help",
                "Обязательные параметры: --family higgs_tts --base FILE --adapter FILE_OR_DIR --output FOLDER --name NAME\nДополнительно: --scale -2..2 (по умолчанию 1), --mode delta_f32|rankwise_f32|rounded_bf16_delta, --lang en|ru|zh|es|fr|pt, --overwrite, --help",
                "必选参数：--family higgs_tts --base FILE --adapter FILE_OR_DIR --output FOLDER --name NAME\n可选参数：--scale -2..2（默认 1），--mode delta_f32|rankwise_f32|rounded_bf16_delta，--lang en|ru|zh|es|fr|pt，--overwrite，--help",
                "Opciones obligatorias: --family higgs_tts --base FILE --adapter FILE_OR_DIR --output FOLDER --name NAME\nOpcionales: --scale -2..2 (predeterminado 1), --mode delta_f32|rankwise_f32|rounded_bf16_delta, --lang en|ru|zh|es|fr|pt, --overwrite, --help",
                "Options obligatoires : --family higgs_tts --base FILE --adapter FILE_OR_DIR --output FOLDER --name NAME\nOptions facultatives : --scale -2..2 (1 par défaut), --mode delta_f32|rankwise_f32|rounded_bf16_delta, --lang en|ru|zh|es|fr|pt, --overwrite, --help",
                "Opções obrigatórias: --family higgs_tts --base FILE --adapter FILE_OR_DIR --output FOLDER --name NAME\nOpcionais: --scale -2..2 (padrão 1), --mode delta_f32|rankwise_f32|rounded_bf16_delta, --lang en|ru|zh|es|fr|pt, --overwrite, --help",
            ],
            "unknown" => ["Unknown option", "Неизвестный параметр", "未知选项", "Opción desconocida", "Option inconnue", "Opção desconhecida"],
            "duplicate" => ["Duplicate option", "Повторный параметр", "重复选项", "Opción duplicada", "Option répétée", "Opção duplicada"],
            "missing" => ["Missing value for option", "Нет значения параметра", "选项缺少值", "Falta el valor de la opción", "Valeur manquante pour l’option", "Falta o valor da opção"],
            "required" => ["Required option missing", "Отсутствует обязательный параметр", "缺少必选项", "Falta una opción obligatoria", "Option obligatoire manquante", "Falta uma opção obrigatória"],
            "invalid" => ["Invalid value for option", "Недопустимое значение параметра", "选项值无效", "Valor de opción no válido", "Valeur d’option invalide", "Valor de opção inválido"],
            "name" => ["Name must contain 1–80 ASCII letters, digits, hyphens or underscores", "Имя должно содержать 1–80 латинских букв ASCII, цифр, дефисов или подчёркиваний", "名称须包含 1–80 个 ASCII 字母、数字、连字符或下划线", "El nombre debe tener 1–80 letras ASCII, dígitos, guiones o guiones bajos", "Le nom doit contenir 1 à 80 lettres ASCII, chiffres, tirets ou traits de soulignement", "O nome deve conter 1–80 letras ASCII, dígitos, hífens ou sublinhados"],
            "scale" => ["Scale must be a finite number between -2 and 2", "Масштаб должен быть конечным числом от -2 до 2", "缩放值必须是 -2 到 2 之间的有限数", "La escala debe ser un número finito entre -2 y 2", "Le coefficient doit être un nombre fini entre -2 et 2", "A escala deve ser um número finito entre -2 e 2"],
            "base" => ["Reading base model", "Чтение базовой модели", "读取基础模型", "Leyendo el modelo base", "Lecture du modèle de base", "Lendo o modelo base"],
            "adapter" => ["Reading adapter", "Чтение адаптера", "读取适配器", "Leyendo el adaptador", "Lecture de l’adaptateur", "Lendo o adaptador"],
            "binding" => ["Binding tensors", "Сопоставление тензоров", "匹配张量", "Vinculando tensores", "Association des tenseurs", "Associando tensores"],
            "merge" => ["Merging weights", "Объединение весов", "合并权重", "Fusionando pesos", "Fusion des poids", "Mesclando pesos"],
            "publish" => ["Publishing output", "Сохранение результата", "发布输出", "Publicando la salida", "Publication du résultat", "Publicando a saída"],
            "bad_base" => ["Check the Higgs (Q8_0 / Q6_K / Q4_K_M) file and its configuration files.", "Проверьте файл Higgs (Q8_0 / Q6_K / Q4_K_M) и файлы конфигурации рядом с ним.", "请检查 Higgs (Q8_0 / Q6_K / Q4_K_M) 文件及其配置文件。", "Compruebe el archivo Higgs (Q8_0 / Q6_K / Q4_K_M) y su configuración.", "Vérifiez le fichier Higgs (Q8_0 / Q6_K / Q4_K_M) et ses fichiers de configuration.", "Verifique o arquivo Higgs (Q8_0 / Q6_K / Q4_K_M) e seus arquivos de configuração."],
            "bad_adapter" => ["Check the LoRA files, rank and alpha.", "Проверьте файлы LoRA, ранг и коэффициент альфа.", "请检查 LoRA 文件、秩和 alpha 值。", "Compruebe los archivos LoRA, el rango y el valor alfa.", "Vérifiez les fichiers LoRA, le rang et le coefficient alpha.", "Verifique os arquivos LoRA, o posto e o valor alfa."],
            "bad_binding" => ["Tensor names and shapes must match the base.", "Имена и размеры тензоров должны соответствовать базовой модели.", "张量名称和形状必须与基础模型匹配。", "Los nombres y dimensiones de los tensores deben coincidir con el modelo base.", "Les noms et dimensions des tenseurs doivent correspondre au modèle de base.", "Os nomes e as dimensões dos tensores devem corresponder ao modelo base."],
            "bad_merge" => ["Merge failed. No model was published.", "Слияние прервано. Новая модель не сохранена.", "合并失败。未保存新模型。", "Error al fusionar. No se guardó el modelo nuevo.", "Échec de la fusion. Le nouveau modèle n’a pas été enregistré.", "Falha na fusão. O novo modelo não foi salvo."],
            "bad_output" => ["Choose a new folder or use --overwrite for a matching output.", "Выберите новую папку или укажите --overwrite для замены совместимого результата.", "请选择新文件夹，或用 --overwrite 替换匹配的输出。", "Elija una carpeta nueva o use --overwrite para sustituir un resultado compatible.", "Choisissez un nouveau dossier ou utilisez --overwrite pour remplacer un résultat compatible.", "Escolha uma nova pasta ou use --overwrite para substituir um resultado compatível."],
            "done" => ["Merged tensors", "Объединено тензоров", "已合并张量", "Tensores fusionados", "Tenseurs fusionnés", "Tensores mesclados"],
            "settings" => ["In Settings → Models → Voicing, enter this folder for the custom Higgs model", "В настройках откройте «Модели» → «Озвучка» и укажите эту папку для своей модели Higgs", "在设置 → 模型 → 配音中，将自定义 Higgs 模型设为此文件夹", "En Ajustes → Modelos → Locución, indique esta carpeta para su modelo Higgs", "Dans Paramètres → Modèles → Voix, indiquez ce dossier pour votre modèle Higgs", "Em Configurações → Modelos → Narração, indique esta pasta para o seu modelo Higgs"],
            "cwd" => ["Cannot determine the current directory", "Не удалось определить текущую папку", "无法确定当前目录", "No se pudo determinar el directorio actual", "Impossible de déterminer le dossier courant", "Não foi possível determinar o diretório atual"],
            _ => unreachable!(),
        };
        translations[$lang.0]
    }};
}

fn stage_message(lang: Language, stage: Stage) -> &'static str {
    match stage {
        Stage::Base => message!(lang, base),
        Stage::Adapter => message!(lang, adapter),
        Stage::Binding => message!(lang, binding),
        Stage::Merge => message!(lang, merge),
        Stage::Publish => message!(lang, publish),
    }
}

enum Parsed {
    Help(Language),
    Run(Language, Options),
}

fn parse(args: Vec<OsString>) -> Result<Parsed, String> {
    let lang = args
        .windows(2)
        .find(|pair| pair[0] == "--lang")
        .and_then(|pair| pair[1].to_str())
        .and_then(Language::parse)
        .unwrap_or(Language(0));
    let mut seen = std::collections::HashSet::new();
    let mut family = None;
    let mut base = None;
    let mut adapter = None;
    let mut output = None;
    let mut name = None;
    let mut scale = 1.0;
    let mut mode = Mode::DeltaF32;
    let mut overwrite = false;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let flag = arg
            .to_str()
            .ok_or_else(|| message!(lang, unknown).to_owned())?;
        if !matches!(
            flag,
            "--family"
                | "--base"
                | "--adapter"
                | "--output"
                | "--name"
                | "--scale"
                | "--mode"
                | "--lang"
                | "--overwrite"
                | "--help"
        ) {
            return Err(format!("{}: {flag}", message!(lang, unknown)));
        }
        if !seen.insert(flag.to_owned()) {
            return Err(format!("{}: {flag}", message!(lang, duplicate)));
        }
        if flag == "--help" {
            return Ok(Parsed::Help(lang));
        }
        if flag == "--overwrite" {
            overwrite = true;
            continue;
        }
        let value = iter
            .next()
            .filter(|v| !v.is_empty() && !v.to_string_lossy().starts_with("--"))
            .ok_or_else(|| format!("{}: {flag}", message!(lang, missing)))?;
        match flag {
            "--base" => base = Some(PathBuf::from(value)),
            "--adapter" => adapter = Some(PathBuf::from(value)),
            "--output" => output = Some(PathBuf::from(value)),
            _ => {
                let text = value
                    .to_str()
                    .ok_or_else(|| format!("{}: {flag}", message!(lang, invalid)))?;
                match flag {
                    "--family" if text == "higgs_tts" => family = Some(()),
                    "--name" => {
                        if !validate_name(text) {
                            return Err(message!(lang, name).into());
                        }
                        name = Some(text.to_owned());
                    }
                    "--scale" => {
                        scale = text
                            .parse::<f64>()
                            .ok()
                            .filter(|n| n.is_finite() && (-2.0..=2.0).contains(n))
                            .ok_or_else(|| message!(lang, scale).to_owned())?
                            as f32;
                    }
                    "--mode" => {
                        mode = match text {
                            "delta_f32" => Mode::DeltaF32,
                            "rankwise_f32" => Mode::RankwiseF32,
                            "rounded_bf16_delta" => Mode::RoundedBf16Delta,
                            _ => return Err(format!("{}: {flag}", message!(lang, invalid))),
                        }
                    }
                    "--lang" if Language::parse(text).is_some() => (),
                    _ => return Err(format!("{}: {flag}", message!(lang, invalid))),
                }
            }
        }
    }
    let required = |flag: &str| format!("{}: {flag}", message!(lang, required));
    family.ok_or_else(|| required("--family"))?;
    Ok(Parsed::Run(
        lang,
        Options {
            base: base.ok_or_else(|| required("--base"))?,
            adapter: adapter.ok_or_else(|| required("--adapter"))?,
            output: output.ok_or_else(|| required("--output"))?,
            name: name.ok_or_else(|| required("--name"))?,
            scale,
            mode,
            overwrite,
        },
    ))
}

pub fn run() -> Result<(), String> {
    match parse(std::env::args_os().skip(1).collect())? {
        Parsed::Help(lang) => {
            println!("{}\n{}", message!(lang, usage), message!(lang, help));
        }
        Parsed::Run(lang, mut opts) => {
            if opts.output.is_relative() {
                let cwd =
                    std::env::current_dir().map_err(|e| format!("{}: {e}", message!(lang, cwd)))?;
                opts.output = cwd.join(&opts.output);
            }
            let mode = match opts.mode {
                Mode::DeltaF32 => "delta_f32",
                Mode::RankwiseF32 => "rankwise_f32",
                Mode::RoundedBf16Delta => "rounded_bf16_delta",
            };
            eprintln!(
                "--family higgs_tts --scale {} --mode {mode}\n--base {}\n--adapter {}\n--output {}",
                opts.scale,
                opts.base.display(),
                opts.adapter.display(),
                opts.output
                    .join(format!("merged-{}.gguf", opts.name))
                    .display()
            );
            let count = execute_with_progress(&opts, |stage, done, _| {
                if done == 0 {
                    eprintln!("{}", stage_message(lang, stage));
                }
                Ok(())
            })
            .map_err(|(stage, detail)| {
                let hint = match stage {
                    Stage::Base => message!(lang, bad_base),
                    Stage::Adapter => message!(lang, bad_adapter),
                    Stage::Binding => message!(lang, bad_binding),
                    Stage::Merge => message!(lang, bad_merge),
                    Stage::Publish => message!(lang, bad_output),
                };
                format!("{} — {hint}\n{detail}", stage_message(lang, stage))
            })?;
            println!(
                "{}: {count}\n{}: {}",
                message!(lang, done),
                message!(lang, publish),
                opts.output.display()
            );
            println!("{}\n{}", message!(lang, settings), opts.output.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(extra: &[&str]) -> Vec<OsString> {
        [
            "--family",
            "higgs_tts",
            "--base",
            "base.gguf",
            "--adapter",
            "adapter",
            "--output",
            "out",
            "--name",
            "Demo",
        ]
        .into_iter()
        .chain(extra.iter().copied())
        .map(OsString::from)
        .collect()
    }

    #[test]
    fn defaults_and_options() {
        match parse(args(&[])).unwrap_or_else(|e| panic!("{e}")) {
            Parsed::Run(_, opts) => {
                assert_eq!(opts.scale, 1.0);
                assert!(matches!(opts.mode, Mode::DeltaF32));
                assert!(!opts.overwrite);
            }
            _ => panic!("expected run"),
        }
        match parse(args(&[
            "--scale",
            "-2",
            "--mode",
            "rankwise_f32",
            "--lang",
            "ru",
            "--overwrite",
        ]))
        .unwrap_or_else(|e| panic!("{e}"))
        {
            Parsed::Run(lang, opts) => {
                assert_eq!(lang.0, 1);
                assert_eq!(opts.scale, -2.0);
                assert!(matches!(opts.mode, Mode::RankwiseF32));
                assert!(opts.overwrite);
            }
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn rejects_invalid_values_and_duplicates() {
        for extra in [
            vec!["--scale", "NaN"],
            vec!["--scale", "2.01"],
            vec!["--scale", "2.00000001"],
            vec!["--mode", "other"],
            vec!["--lang", "de"],
            vec!["--name", "second"],
            vec!["--unknown"],
            vec!["--scale"],
            vec!["--adapter", "other"],
        ] {
            assert!(parse(args(&extra)).is_err());
        }
        let mut invalid_name = args(&[]);
        *invalid_name.last_mut().unwrap() = OsString::from("../Demo");
        assert!(parse(invalid_name).is_err());
        assert!(parse(vec![]).is_err());
    }

    #[test]
    fn help_and_errors_use_requested_language() {
        let help = ["--help", "--lang", "zh"].map(OsString::from).to_vec();
        match parse(help).unwrap_or_else(|e| panic!("{e}")) {
            Parsed::Help(lang) => assert_eq!(message!(lang, usage), "用法"),
            _ => panic!("expected help"),
        }
        let err = parse(args(&["--lang", "fr", "--scale", "3"]))
            .err()
            .unwrap();
        assert!(err.contains("coefficient"));
    }
}
