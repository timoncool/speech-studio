import type { Draft } from "./reportPreview";

// Внешние ссылки студии: репозиторий, ишью, лицензии, автор и поддержка.
const REPO = "https://github.com/timoncool/speech-studio";

export const LINKS = {
  repo: REPO,
  issues: `${REPO}/issues`,
  releases: `${REPO}/releases`,
  license: `${REPO}/blob/main/LICENSE`,
  modelLicenses: `${REPO}#license`,
};

/**
 * GitHub's choice of forms (bug, idea, question) with what the studio knows passed along: the keys are the `id`s
 * of the text fields in `.github/ISSUE_TEMPLATE/*.yml`, and the chosen form fills a field from the query
 * parameter of the same name.
 */
export function issueReportUrl(version: string, gpu?: { name?: string | null; driverVersion?: string | null } | null): string {
  const query = new URLSearchParams({ version });
  const agent = navigator.userAgent;
  const os = /Windows/.test(agent) ? "Windows" : /Mac OS X|Macintosh/.test(agent) ? "macOS" : /Linux/.test(agent) ? "Linux" : "";
  if (os) query.set("os", os);
  if (gpu?.name) query.set("gpu", gpu.driverVersion ? `${gpu.name}, driver ${gpu.driverVersion}` : gpu.name);
  return `${REPO}/issues/new/choose?${query.toString()}`;
}

const templates = {
  bug: ["1-bug.yml", "what", "steps", "expected"],
  idea: ["2-idea.yml", "problem", "idea", "examples"],
  question: ["3-question.yml", "question"],
} as const;

// URLs persist in browser history. Only generic studio vocabulary can be copied, not arbitrary prose.
const genericTerms = [
  /^(?:a|an|the|to|is|in|at|on|of|for|and|it|how|can|i|do|does|not|when|after|before|with|no|my)$/i,
  /^(?:speech|studio|audio|voice|playback|play|stops|stopped|start|fails|failed|broken|error|sound|export|import|open|project)$/i,
  /^(?:new|add|shortcut|press|click|button|rename|save|load|file|text|chapter|block|silent|pause|longer|change|speed|settings)$/i,
  /^(?:как|мне|в|на|и|не|при|после|до|открыть|проект|нажать|воспроизведение|звук|пропадает|нет|ошибка|экспорт)$/i,
  /^(?:озвучка|останавливается|работает|добавить|кнопку|паузу|голос|текст|настройки)$/i,
  /^(?:comment|je|le|la|les|un|une|de|du|des|en|et|ne|pas|son|lecture|arrête|erreur|exporter|ouvrir|projet)$/i,
  /^(?:cómo|como|el|los|un|una|de|del|en|y|no|se|detiene|reproducción|sonido|error|exportar|abrir|proyecto)$/i,
  /^(?:o|os|um|uma|e|não|para|reprodução|som|erro|exportar|abrir|projeto)$/i,
  /^(?:nasıl|bir|ve|ile|sonra|önce|ses|çalma|oynatma|duruyor|durdu|yok|hata|proje|aç|açmak|dışa|aktarma|ekle|düğme|ayarlar)$/iu,
  /^(?:如何|播放|停止|没有|声音|导出|项目|打开|失败|错误|添加|按钮|语音|设置)+$/u,
];

function safeText(text: string) {
  if (text.length > 400) return false;
  return text.split(/[ ,!?。！？\n]+/u).every(word => !word || genericTerms.some(term => term.test(word)));
}

export function reportTemplate(draft: Draft, prefill: boolean, version: string, gpu?: { name?: string | null } | null) {
  const [template, ...keys] = templates[draft.kind];
  const base = `${REPO}/issues/new?template=${template}`;
  if (!prefill) return { url: base, omitted: false };
  const fields = [draft.what, draft.steps, draft.expected].slice(0, keys.length).map(value => value.trim());
  if (!fields.every(safeText)) return { url: base, omitted: true };
  const query = new URLSearchParams();
  keys.forEach((key, index) => {
    if (fields[index]) query.set(key, fields[index]);
  });
  if (draft.kind !== "idea") {
    if (/^\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(version)) query.set("version", version);
    const agent = navigator.userAgent;
    const os = /Windows/.test(agent) ? "Windows" : /Mac OS X|Macintosh/.test(agent) ? "macOS" : /Linux/.test(agent) ? "Linux" : "";
    if (os) query.set("os", os);
    if (gpu?.name && /^(?:(?:NVIDIA )?(?:GeForce )?(?:RTX|GTX)|(?:AMD )?Radeon RX) \d{3,4}(?: Ti| XT)?$/i.test(gpu.name)) {
      query.set("gpu", gpu.name);
    }
  }
  const url = `${base}&${query}`;
  return url.length <= 1800 ? { url, omitted: false } : { url: base, omitted: true };
}

export const DONATE = {
  lava: "https://app.lava.top/products/b2b5622d-76aa-4f3f-a551-863974877dc5/46fa7e6f-7a34-4c7c-b171-fab47d03eae0?currency=USD",
  boosty: "https://boosty.to/neuro_art",
  page: "https://timoncool.github.io/speech-studio/donate.html",
};

/** Where to find the author, the same list in every studio; each link is signed "Network · name". */
export const AUTHOR_LINKS: { network: "Telegram" | "X" | "GitHub"; name: string; url: string }[] = [
  { network: "Telegram", name: "@nerual_dreming", url: "https://t.me/nerual_dreming" },
  { network: "Telegram", name: "@neuroport", url: "https://t.me/neuroport" },
  { network: "X", name: "@nerualdreming", url: "https://x.com/nerualdreming" },
  { network: "GitHub", name: "timoncool", url: "https://github.com/timoncool" },
];
