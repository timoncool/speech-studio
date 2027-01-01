import { ArrowLeft, BookOpen, BookUp, ChartGantt, Check, CopyPlus, Download, Drama, FileText, History, ListOrdered, Loader2, MessagesSquare, PenLine, Play, Redo2, Search, Settings2, Sparkles, SpellCheck, Square, Trash2, Undo2, Users, Wand2, Wrench, X, ListChecks } from "lucide-react";
import { closestCenter, DndContext, type CollisionDetection } from "@dnd-kit/core";
import { SortableContext, verticalListSortingStrategy } from "@dnd-kit/sortable";
import type { VoiceAge, VoiceGender } from "../../lib/api";
import { errorText } from "../../lib/voices";
import { currentUiZoom } from "../../lib/uiScale";
import { activeTake, engineOf, newId, reviewableTake, VOICE_FX, speechApi, voiceOf } from "../../lib/speech";
import { openSettings } from "../../lib/settingsNav";
import { snapshotRev } from "../../lib/api";
import { followJob } from "../../lib/followJob";
import { named } from "../../lib/a11y";
import i18n from "../../lib/i18n";
import { LAYER_OPENED } from "../../lib/escape";
import { AGENT_ACTION, bridgeError, SECRET } from "../../lib/mcpBridge";
import { matches, typingIn, unclaimedDelete } from "../../lib/shortcuts";
import { useStore } from "../../store";
import { blockPasses, BOOK_STAGES, STAGE_FACTS, STATUS_FILTERS, type BookStage, type BookStageFact, type StatusFilter } from "../../lib/blockFilter";
import { blockSeed, chapterVoiceEngine, clearUnsupportedSeeds, patchReviewedBlock } from "../../lib/blockEdits";
import { runCovers } from "../../lib/playbackQueue";
import EditorMore from "../EditorMore";
import ConfirmDialog from "../ConfirmDialog";
import SourceNotes from "../SourceNotes";
import ErrorNote from "../ErrorNote";
import Hint, { Tip } from "../Hint";
import type { EditorModel } from "./ProjectEditor";
import BookImport from "./BookImport";
import StepBar from "./StepBar";
import SelectionToolbar from "./SelectionToolbar";
import LintDialog from "./LintDialog";
import EngineAB from "./EngineAB";
import QualityReport, { QualityButton } from "./QualityReport";
import OwnParams from "./OwnParams";
import { voxParent } from "../../lib/voxAdapterChoice";
import DirectorAsk from "./DirectorAsk";
import EnrichDialog from "./EnrichDialog";
import Transport from "./Transport";
import RecastDialog from "./RecastDialog";
import { MannerHost } from "../performance/ActingHelp";
import EnsembleCast from "./EnsembleCast";
import EditProposal from "./EditProposal";
import { CastRoles } from "./CastActions";
import BlockRow, { ChapterVoicePicker } from "./BlockRow";
import BlockTagMenu from "./BlockTagMenu";
import BlockDictation from "./BlockDictation";
import { createRef, Fragment, useLayoutEffect, useRef, type SyntheticEvent } from "react";
import { registerActingEditor } from "../../lib/performance/actingSettings";
import { PreviousDialog } from "./DirectorCompare";
import { TimelineDecisionReload } from "../../lib/directorMatchPrevious";
import LazyBlock from "./LazyBlock";
import { LAZY_FROM } from "./blockRows";
import VoicePicker from "./VoicePicker";
import ProjectSettings from "./ProjectSettings";
import FragmentRevoice from "./FragmentRevoice";
import ProjectTextDialog from "./ProjectTextDialog";
import ExportDialog from "./ExportDialog";
import DictionaryDialog from "./DictionaryDialog";
import SearchReplace from "./SearchReplace";
import ProjectTimeline, { type Montage, type OverlapChoice } from "./ProjectTimeline";
import MusicDialog from "./MusicDialog";
import EngineSelect from "./EngineSelect";
import HistoryDialog from "./HistoryDialog";

// The shortcut displayed in this window can differ from shared storage.
// Match the localized command around its interpolated shortcut instead.
function newProjectLabel() {
  const [prefix, suffix] = i18n.t("nav.newTitle", { keys: "\u0000" }).split("\u0000");
  return (label: string) => label.startsWith(prefix) && label.endsWith(suffix);
}

function paletteNavigation() {
  const fresh = newProjectLabel();
  const listening = i18n.t("hotkeys.modeListening");
  const live = i18n.t("hotkeys.modeLive");
  return (option: Element) => {
    const label = option.firstElementChild?.textContent;
    return !!label && (fresh(label) || label === listening || label === live);
  };
}

function protectBookNavigation() {
  const marked = new Set<Element>();
  const protect = (control: Element) => {
    if (control.hasAttribute(SECRET)) return;
    control.setAttribute(SECRET, "book-navigation");
    marked.add(control);
  };
  const fresh = newProjectLabel();
  for (const list of document.querySelectorAll('[role="tablist"]')) {
    if (list.getAttribute("aria-label") === i18n.t("modes.label")) {
      list.querySelectorAll('[role="tab"][aria-selected="false"]').forEach(protect);
    }
  }
  for (const item of document.querySelectorAll('[role="group"] button[aria-label]')) {
    if (fresh(item.getAttribute("aria-label")!)) protect(item);
  }
  const home = document.querySelector('#speech-way-panel[aria-labelledby="speech-way-book"]');
  const markProjects = (root: Element) => {
    root.querySelectorAll('section[aria-labelledby="recent-title"] li:not([data-mcp-row]) > button:first-child').forEach(protect);
    for (const control of root.querySelectorAll("li[data-mcp-row] button")) {
      if (control.getAttribute("aria-label") === i18n.t("renders.openProject") || control.textContent === i18n.t("batch.open")) protect(control);
    }
  };
  const projects = new MutationObserver(records => {
    for (const record of records) {
      if (record.addedNodes.length && record.target instanceof Element) markProjects(record.target);
    }
  });
  if (home) {
    document.querySelectorAll('[aria-controls="speech-way-panel"]:not(#speech-way-book)').forEach(protect);
    home.closest("main")?.querySelectorAll('section[aria-labelledby="recent-title"], section[aria-label]').forEach(section => {
      if (section.getAttribute("aria-labelledby") !== "recent-title" && section.getAttribute("aria-label") !== i18n.t("batch.speechTitle")) return;
      markProjects(section);
      projects.observe(section, { subtree: true, childList: true });
    });
  }
  let palette: Element | null = null;
  const markOptions = () => {
    const navigates = paletteNavigation();
    palette?.querySelectorAll('[role="option"]').forEach(option => {
      if (navigates(option)) protect(option);
    });
  };
  const options = new MutationObserver(markOptions);
  const watchPalette = () => {
    const list = Array.from(document.querySelectorAll('[role="listbox"]')).find(el => el.getAttribute("aria-label") === i18n.t("palette.title"));
    if (!list || list === palette) return;
    palette = list;
    options.disconnect();
    options.observe(list, { childList: true, characterData: true, subtree: true });
    markOptions();
  };
  watchPalette();
  // The palette registers its Escape layer even in a background window,
  // where focusing its input need not dispatch focusin.
  window.addEventListener(LAYER_OPENED, watchPalette);
  return () => {
    projects.disconnect();
    options.disconnect();
    window.removeEventListener(LAYER_OPENED, watchPalette);
    for (const control of marked) {
      if (control.getAttribute(SECRET) === "book-navigation") control.removeAttribute(SECRET);
    }
  };
}

function previewGuard(button: HTMLButtonElement | null) {
  return button ? protectBookNavigation() : undefined;
}

// SpeechPage loads this module for both entry points. BookStart and BookImport
// own their controls: watch just the action row from dispatch until settlement.
if (typeof document !== "undefined" && typeof MutationObserver !== "undefined") {
  let watching: { actions: Element; ownsEscape: () => boolean; sync: () => void; stop: () => void } | undefined;
  const busy = () => {
    watching?.sync();
    return !!document.querySelector(`button[${SECRET}="book-cancel"]`);
  };
  const watchActions = (actions: Element, chapter?: Element) => {
    if (watching?.actions === actions) return;
    watching?.stop();
    const book = actions.closest('[aria-labelledby="book-title"]');
    const overlays = () => document.querySelectorAll('[aria-modal="true"], body > [role="listbox"], [role="menu"]');
    const existing = new Set(book ? overlays() : undefined);
    const ownsEscape = () => {
      if (!book) return false;
      // During editor count/apply the editor's own Escape layer already
      // guards the book. Let the stack dispatch to any newer layer first.
      if (!chapter && book.closest("[data-book-escape-guard]")) return false;
      // Home and chapter reads share BookImport's unconditional close.
      // A later dialog or combobox portal need not follow the book in DOM order.
      return !Array.from(overlays()).some(layer => !existing.has(layer));
    };
    let release: (() => void) | undefined;
    let cancel: Element | undefined;
    const sync = () => {
      const label = i18n.t("common.cancel");
      const button = actions.isConnected && Array.from(actions.querySelectorAll("button")).find(item => item.textContent === label);
      if (!button) {
        stop();
        return;
      }
      if (button === cancel) return;
      if (cancel?.getAttribute(SECRET) === "book-cancel") cancel.removeAttribute(SECRET);
      cancel = button;
      cancel.setAttribute(SECRET, "book-cancel");
      release ??= protectBookNavigation();
    };
    const observer = new MutationObserver(records => {
      if (watching?.actions !== actions) return;
      if (!actions.isConnected || records.some(record => record.target === chapter || actions.contains(record.target))) sync();
    });
    observer.observe(actions, { childList: true, characterData: true, subtree: true });
    // A cached chapter toggles without ever showing a Cancel button.
    if (chapter) observer.observe(chapter, { attributes: true, attributeFilter: ["aria-expanded"] });
    // Detect removal of an ancestor without observing its other descendants.
    for (let parent = actions.parentElement; parent; parent = parent.parentElement) {
      observer.observe(parent, { childList: true });
    }
    const stop = () => {
      observer.disconnect();
      if (cancel?.getAttribute(SECRET) === "book-cancel") cancel.removeAttribute(SECRET);
      release?.();
      watching = undefined;
    };
    watching = { actions, ownsEscape, sync, stop };
  };
  document.addEventListener("change", event => {
    const input = event.target;
    if (input instanceof HTMLInputElement && input.files?.length && input.parentElement
      && input.closest('#speech-way-panel[aria-labelledby="speech-way-book"]')) watchActions(input.parentElement);
  }, true);
  document.addEventListener("click", event => {
    const button = event.target instanceof Element ? event.target.closest("button") : null;
    if (!button || button.hasAttribute(SECRET)) return;
    const footer = button.closest('[role="dialog"][aria-labelledby="book-title"]')?.lastElementChild;
    if (!footer) return;
    if (footer.contains(button) && button.textContent !== i18n.t("book.rebuildBack")) watchActions(footer);
    else if (button.matches("li button[aria-expanded]")) watchActions(footer, button);
  }, true);

  // Escape layers also listen in the window capture phase. Register ahead
  // of the dialogs, but arm only for the bridge's synchronous key dispatch.
  let agentKey = false;
  window.addEventListener("keydown", key => {
    if (!agentKey || key.isTrusted) return;
    agentKey = false;
    const dismissBook = key.key === "Escape" && watching?.ownsEscape();
    // ui_type can filter the palette and dispatch Enter in the same task,
    // before any observer sees the new selection.
    const navigation = key.key === "Enter" && Array.from(document.querySelectorAll('[role="listbox"] [role="option"][aria-selected="true"]'))
      .filter(option => option.closest('[role="listbox"]')?.getAttribute("aria-label") === i18n.t("palette.title"))
      .some(paletteNavigation());
    if (!dismissBook && !matches(key, "modeListening") && !matches(key, "modeLive") && !matches(key, "new")
      && !navigation) return;
    key.preventDefault();
    key.stopImmediatePropagation();
  }, true);

  let restoreNavigation: (() => void) | undefined;
  window.addEventListener(AGENT_ACTION, event => {
    const { command } = (event as CustomEvent<{ command: string }>).detail;
    if (command === "navigate" || command === "editor_open") {
      // BridgeHost takes its store snapshot immediately, even for editor_open
      // which then awaits the project list. Reject at setMode, before either
      // the mode or requestOpen's remembered project can change.
      restoreNavigation?.();
      if (command === "navigate" && !busy()) return;
      const { setMode } = useStore.getState();
      const guarded: typeof setMode = mode => {
        restore();
        if (busy() && (command === "editor_open" || mode !== "speech")) {
          throw bridgeError("failed", { command, reason: "A book operation is active. Wait for it to finish." });
        }
        setMode(mode);
      };
      const restore = () => {
        if (restoreNavigation !== restore) return;
        restoreNavigation = undefined;
        if (useStore.getState().setMode === guarded) useStore.setState({ setMode });
      };
      restoreNavigation = restore;
      useStore.setState({ setMode: guarded });
      queueMicrotask(restore);
    } else if ((command === "press_key" || command === "type") && busy()) {
      agentKey = true;
      queueMicrotask(() => { agentKey = false; });
    }
  });
}

// After a large scroll the closest mounted row can be pages away. Expanding its neighbors
// would walk the entire gap before the observer reports the new viewport.
const blockCollision: CollisionDetection = (args) => {
  const collisions = closestCenter(args);
  if (!args.pointerCoordinates) return collisions;
  return collisions.filter(({ id }) => {
    const rect = args.droppableRects.get(id);
    return rect && rect.bottom > 0 && rect.top < window.innerHeight;
  });
};

export function ActingRestartGuard({ model }: { model: EditorModel }) {
  const { pid, project, flushStrict } = model;
  const latest = useRef(model);
  useLayoutEffect(() => { latest.current = model; });
  useLayoutEffect(() => registerActingEditor({
    flushStrict,
    current: () => {
      const state = latest.current;
      return !!pid && !!project && state.pid === pid && state.project === project
        && state.error === null && state.conflict === null && state.saving === false
        && state.dirty === 0 && state.job === null && state.stoppingJob === null
        && state.jobError === null && state.synthQueue?.length === 0 && state.playing === null
        && state.currentBook === null && state.fragment === null && state.comparing === null
        && state.stressing === null && state.asking === null && state.enriched === null
        && state.unlinkDialog === null && state.recast === null && !state.storyDialog
        && [state.pendingAutoplay, state.castOpen, state.searching,
          state.exporting, state.casting, state.picking, state.splitting, state.enriching,
          state.spelling, state.dictionary, state.textDialog, state.timelineOpen, state.musicOpen,
          state.history, state.quality, state.linting, state.settings].every(flag => flag === false)
        && state.diagnosticActivity?.isBusy() === false && state.isDiagnosticCurrent?.() === true;
    },
  }), [pid, project, flushStrict]);
  return null;
}

// eslint-disable-next-line react-refresh/only-export-components
export function renderEditor(model: EditorModel) {
  const editorBack = createRef<HTMLButtonElement>();
  const {
    pid, onBack, leaveProject, t, i18n, project, error, saving, edit, undo, redo, canUndo, canRedo, afterSave, flushStrict, reload, replace,
    blockList, locate, blocks, blockIndex, counts, stateOf, engines, simple, keys, pushActivity,
    job, stoppingJob, jobError, setJobError, runSynth, stopSynth, dirty, cost,
    synthQueue, setQueueList, queueOpen, setQueueOpen, editQueued,
    settings, setSettings, exporting, setExporting, exported, setExported, dictionary, setDictionary, onDictionarySaved,
    searching, setSearching, found, setFound, onFound, timelineOpen, setTimelineOpen, musicOpen, setMusicOpen,
    history, setHistory, linting, setLinting, quality, setQuality, comparing, setComparing, fragment, setFragment,
    textDialog, setTextDialog, bookFile, bookDialog, currentBook, bookPreview, privatePreview, openEditedBook, closeBook, rememberApplyOutcome, beforeBookSubmit, bookCreated,
    castOpen, setCastOpen, casting, castCharacters, picking, autoCast, speakers, tintOf, castVoice, setCharacter, addLastBlock,
    recast, setRecast, castBlocks, setCast, emotions, setEmotion, variantsFor,
    enriching, enrich, enriched, setEnriched, asking, setAsking, direct, splitting, splitSpeech,
    note, setNote, notes, stressMissing, setStressMissing, stressing, stressBlocks,
    canSpell, spelling, spellSelection,
    selected, setSelected, shownState, setShownState, shownReview, setShownReview, filterQuery, setFilterQuery,
    matchAt, setMatchAt, countOf, countText, shownBlocks, shownIds, keptIds, revealBlock,
    bookStages, stageView, stageResultIndex, openBookStage, focusStageFact, stepStageResult, returnSelection, returnToSelection, revealKeep,
    sensors, neighbors, onDragPending, onDragStart, onDragOver, onDragEnd, clearDrag, announcements, chapterItemIds,
    actions, panel, wide, side, setSide, touchBlock,
    menu, setMenu, menuRef, menuIds, cloneChosen, addNear, markReview, deleteChosen,
    playing, playingTake, queue, audio, playMedia, paused, speed, waitAt, transportBlocks, continuous, auditioning,
    toggleContinuous, timeline, seekToProject, listenFrom, playBlock, pauseAudio, resumeAudio, stopAudio,
    skip, changeRate, showBlock, editSpoken,
  } = model;

  const previewStatus = (
    <>
      {currentBook && bookPreview.phase && (
        <div className="flex flex-wrap items-center gap-2 px-5 py-2 text-[12px]">
          <span role="status">
            {bookPreview.phase === "uploading" ? t("listen.uploading") : bookPreview.phase === "processing" ? t("book.processing")
              : bookPreview.phase === "canceling" ? t("jobs.cancelling") : t("jobs.state.cancelled")}
          </span>
          <span className="truncate">{currentBook.choice.file.name}</span>
          {bookPreview.phase !== "cancelled" && (
            <button ref={previewGuard} type="button" data-mcp-secret="book-cancel" disabled={bookPreview.phase === "canceling"} onClick={() => void bookPreview.cancel()}
              className="text-[var(--color-accent)] underline disabled:opacity-40">{t("common.cancel")}</button>
          )}
        </div>
      )}
      {currentBook && bookPreview.error && <p role="alert" className="px-5 py-2 text-[12px] text-[var(--color-warn)] break-words">{bookPreview.error}</p>}
    </>
  );
  if (!project) {
    return (
      <main className="flex-1 grid place-items-center px-4">
        <div className="max-w-md text-center space-y-3">
          {error ? (
            <p role="alert" className="text-[13px] text-[var(--color-warn)] break-words">{error}</p>
          ) : (
            <div role="status" className="flex justify-center items-center gap-2 text-[var(--color-muted)]">
              <Loader2 aria-hidden="true" size={20} className="animate-spin" />{t("status.working")}
            </div>
          )}
          {privatePreview && previewStatus}
          <button type="button" data-mcp-secret={privatePreview ? "book-navigation" : undefined} onClick={onBack} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]"><ArrowLeft aria-hidden="true" size={13} />{t("speech.allProjects")}</button>
        </div>
      </main>
    );
  }
  // A listen is between two blocks while its queue waits and nothing sounds: the transport keeps its pause and stop.
  const waiting = !playing && queue.length > 0;
  const editEngine: typeof edit = change => edit(draft => {
    const next = change(draft);
    clearUnsupportedSeeds(next, engines);
    return next;
  });
  // Text search respects retained editors in shownIds; status and review filters override retention.
  const panelIndex = panel ? blockIndex.get(panel) : undefined;
  const panelBlock = panelIndex === undefined ? undefined : blocks[panelIndex];
  const outsideList = panel !== null && (!panelBlock || !shownIds.has(panel)
    || !blockPasses(panelBlock, stateOf(panelBlock), shownState, shownReview, ""));
  const visibleRows = outsideList ? shownBlocks.filter(b => b.id !== panel) : shownBlocks;
  const jumpMatch = (step: 1 | -1) => {
    if (visibleRows === shownBlocks) return model.jumpMatch(step);
    const count = visibleRows.length;
    const next = (Math.min(matchAt, count - 1) + step + count) % count;
    setMatchAt(next);
    revealBlock(visibleRows[next].id);
  };
  const suspended = outsideList && selected.some(id => id === panel || !shownIds.has(id));
  const resetFilters = () => {
    setShownState("all");
    setShownReview("all");
    setFilterQuery("");
    setMatchAt(0);
  };
  const filterInput = createRef<HTMLInputElement>();
  const returnToBlock = () => {
    if (!panelBlock) {
      filterInput.current?.focus();
      return;
    }
    resetFilters();
    revealBlock(panelBlock.id, { focus: true });
  };
  const menuTarget = menu && !suspended && !(outsideList && menu.id === panel) ? blocks.find((b) => b.id === menu.id) ?? null : null;
  const noteBlock = selected.length === 1 ? blocks.find(b => b.id === selected[0]) : undefined;
  const menuPresent = menuIds().filter((id) => blockIndex.has(id));
  const zoom = menu ? currentUiZoom() : 1;
  const assignMenu = menuPresent.length > 0 && menuPresent.every(model.canAssign);
  const canApprove = assignMenu && menuPresent.some(id => reviewableTake(blocks[blockIndex.get(id)!]));
  const menuItem = "w-full inline-flex items-center gap-2 px-2 py-1.5 rounded-md hover:bg-[var(--color-surface-2)] text-left";
  const bar = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] font-medium hover:border-[var(--color-accent)] disabled:opacity-40 transition-colors";
  // React also bubbles portal events through main. Only its DOM subtree
  // is inert; a recorder above the book must still receive its Stop click.
  const guardEditorInput = currentBook?.preview ? (event: SyntheticEvent<HTMLElement>) => {
    if (event.target instanceof Node && event.currentTarget.contains(event.target)) event.stopPropagation();
  } : undefined;
  const stageTitle = (stage: BookStage) => stage === "preparation" ? t("issue047.stagePreparation")
    : stage === "voicing" ? t("simple.step_voice")
    : stage === "review" ? t("issue047.stageReview")
    : t("speech.export");
  const stageIcon = (stage: BookStage) => stage === "preparation" ? <BookOpen aria-hidden="true" size={12} />
    : stage === "voicing" ? <Play aria-hidden="true" size={12} />
    : stage === "review" ? <ListChecks aria-hidden="true" size={12} />
    : <Download aria-hidden="true" size={12} />;
  const stageCount = (stage: BookStage) => stage === "preparation"
    ? bookStages.ids.raw.length + bookStages.ids.unchecked.length
    : stage === "voicing" ? bookStages.ids.unvoiced.length
    : stage === "review" ? bookStages.ids.awaiting.length
    : bookStages.ids.voiced.length;
  const factLabel = (fact: BookStageFact) => {
    const n = countText(bookStages.ids[fact].length);
    switch (fact) {
      case "raw": return t("issue047.preparationRaw", { n });
      case "prepared": return t("issue047.preparationPrepared", { n });
      case "unchecked": return t("issue047.preparationUnchecked", { n });
      case "unvoiced": return t("speech.filter_pending", { n });
      case "voiced": return t("speech.filter_ready", { n });
      case "missing": return t("issue047.missingTake", { n });
      case "awaiting": return t("review.filter_none", { n });
      case "confirmed": return t("review.filter_approved", { n });
      case "fix": return t("review.filter_fix", { n });
      case "stale": return t("speech.filter_stale", { n });
      case "failed": return t("speech.filter_failed", { n });
      case "hidden": return t("issue047.hiddenCount", { n });
      case "skipped": return t("issue047.skippedCount", { n });
    }
  };
  const stageFactButton = (fact: BookStageFact, stage: BookStage) => {
    const active = stageView?.fact === fact;
    return (
      <button key={fact} type="button" data-stage-fact={fact} aria-pressed={active}
        onClick={() => focusStageFact(fact, stage)}
        className={`inline-flex items-center rounded-full border px-2 py-0.5 text-[11px] ${active ? "border-[var(--color-accent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
        {factLabel(fact)}
      </button>
    );
  };
  return (
    <BlockDictation key={pid} pid={pid} blocks={blocks} selected={selected} edit={edit} locate={locate} flushStrict={flushStrict}
      isCurrent={model.isDiagnosticCurrent} undo={undo} canUndo={canUndo}
      subscribe={model.diagnosticActivity.subscribe} editorBack={editorBack}>
    <MannerHost pid={pid} project={project}>
    <main inert={!!currentBook?.preview || !!model.storyDialog}
      ref={suspended ? node => {
        if (!node) return;
        const guardDelete = (event: KeyboardEvent) => {
          if (event.key === "Delete" && !typingIn(event.target) && unclaimedDelete(event)
            && (event.target === document.body || event.target === window || event.target === document
              || (event.target instanceof Node && node.contains(event.target)))) event.preventDefault();
        };
        window.addEventListener("keydown", guardDelete, true);
        return () => window.removeEventListener("keydown", guardDelete, true);
      } : undefined}
      onChangeCapture={guardEditorInput}
      onClickCapture={guardEditorInput}
      className="flex-1 min-h-0 min-w-0 flex flex-col" data-mcp-page={`Speech: ${project.name}`}>
      <ActingRestartGuard model={model} />
      <div className="flex flex-wrap items-center gap-x-2 gap-y-2 px-3 md:px-5 py-2.5 border-b border-[var(--color-border)] bg-[var(--color-surface)]/60">
        <button ref={editorBack} data-mcp-secret={privatePreview ? "book-navigation" : undefined}
          onClick={leaveProject} onKeyDown={event => { if (event.key === "Delete") event.stopPropagation(); }}
          className="grid place-items-center w-9 h-9 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("speech.allProjects"))}><ArrowLeft size={16} /></button>
        <input value={project.name} onChange={(e) => edit((p) => ({ ...p, name: e.target.value }))} aria-label={t("speech.name")}
          className="min-w-0 flex-1 md:min-w-40 truncate bg-transparent text-[15px] font-semibold focus:outline-none rounded px-1 focus:bg-[var(--color-surface-2)]" />
        <span className="hidden sm:inline lg:hidden xl:inline shrink-0 whitespace-nowrap text-[11px] text-[var(--color-muted)] tabnum">{t("speech.readyOf", { ready: counts.ready ?? 0, total: blocks.length - (counts.skipped ?? 0) })}{saving ? ` · ${t("speech.saving")}` : ""}</span>
        <QualityButton key={pid} pid={pid} version={project} onOpen={() => void afterSave("quality", () => setQuality(true))} />
        <SourceNotes key={`notes-${pid}`} pid={pid} project={project} flushStrict={flushStrict}
          selection={noteBlock ? { id: noteBlock.id, from: 0, to: Array.from(noteBlock.text).length } : null}
          current={() => !job && !currentBook && model.isDiagnosticCurrent()}
          reveal={({ id, take, start }, play) => {
            const block = blocks.find(b => b.id === id);
            if (!block || take === null) throw new Error();
            setSelected([id]);
            revealBlock(id, { focus: true });
            if (play) playBlock(block, [], take, start);
          }} />
        <button onClick={undo} disabled={!canUndo} className="hidden sm:grid place-items-center w-8 h-8 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("speech.undo"))}><Undo2 size={15} /></button>
        <button onClick={redo} disabled={!canRedo} className="hidden sm:grid place-items-center w-8 h-8 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("speech.redo"))}><Redo2 size={15} /></button>
        <div className="flex items-center gap-1.5 w-full md:w-auto md:shrink-0 max-md:order-last">
          {job && synthQueue.length > 0 && (
            <div className="relative">
              <button onClick={() => setQueueOpen((v) => !v)} aria-expanded={queueOpen} className={bar}><ListOrdered size={13} />{t("speech.queue", { n: synthQueue.length })}</button>
              {queueOpen && (
                <div className="absolute right-0 top-full mt-1 z-30 w-72 rounded-lg glass-panel p-2 space-y-1 text-[12px]">
                  {synthQueue.map((q) => (
                    <div key={q.n} className="flex items-center gap-2">
                      <span className="flex-1 truncate">{q.scope.ids ? t("speech.queueBlocks", { n: q.scope.ids.length }) : q.scope.from ? t("speech.queueFrom") : t("speech.queueAll")}</span>
                      <Tip text={t("speech.queueEditHint")}><button onClick={() => void editQueued(q)} className="px-1.5 rounded text-[11px] text-[var(--color-muted)] hover:text-[var(--color-accent)]">{t("speech.queueEdit")}</button></Tip>
                      <button onClick={() => speechApi.unqueue(pid, q.n).then(() => speechApi.queue(pid)).then((r) => setQueueList(r.queue), () => undefined)} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-warn)]" {...named(t("speech.unqueue"))}><X size={12} /></button>
                    </div>
                  ))}
                  <button onClick={() => speechApi.unqueue(pid).then(() => setQueueList([]), () => undefined)} className="w-full mt-1 px-2 py-1 rounded border border-[var(--color-border)] text-[11px] hover:border-[var(--color-warn)]">{t("speech.queueClear")}</button>
                </div>
              )}
            </div>
          )}
          {job ? (
            <button onClick={stopSynth} disabled={stoppingJob === job.id} className={`${bar} flex-1 md:flex-none justify-center border-[var(--color-warn)] text-[var(--color-warn)]`}>
              {stoppingJob === job.id ? <Loader2 size={13} className="animate-spin" /> : <Square size={13} />}
              {t(stoppingJob === job.id ? "jobs.cancelling" : "speech.stop")}
            </button>
          ) : (
            <button onClick={() => void runSynth({})} disabled={!dirty} className={`${bar} flex-1 md:flex-none justify-center whitespace-nowrap bg-[var(--color-accent)] text-[var(--color-on-accent)] border-transparent`}><Sparkles size={13} />{t("speech.voiceDirty", { n: dirty })}{cost?.usd != null && <span className="tabnum font-normal opacity-80">{cost.exact ? "" : "≈ "}${cost.usd < 0.01 ? cost.usd.toFixed(4) : cost.usd.toFixed(2)}</span>}</button>
          )}
          <button onClick={() => setExporting(true)} className={`${bar} max-md:hidden`}><Download size={13} />{t("speech.export")}</button>
        </div>
        <div className="hidden md:flex shrink-0 items-center gap-1.5 ml-auto">
          <button onClick={() => setSettings(true)} className={bar} {...named(t("speech.projectSettings"))}><Settings2 size={13} /><span className="hidden min-[1700px]:inline">{t("speech.projectSettings")}</span></button>
          <div role="group" aria-label={t("r34stages.tools")} className="flex items-center gap-1.5">
            <button onClick={() => setSearching((v) => !v)} aria-pressed={searching} className={bar} {...named(t("search.title", { keys: keys.search }))}><Search size={13} /><span className="hidden min-[1440px]:inline">{t("search.open")}</span></button>
            {!simple && <>
              <button onClick={() => setTimelineOpen((v) => !v)} aria-pressed={timelineOpen} className={bar} {...named(t("timeline.hint"))}><ChartGantt size={13} /><span className="hidden min-[1440px]:inline">{t("timeline.open")}</span></button>
              <button onClick={() => setDictionary(true)} className={bar} {...named(t("speech.dictionaryHint"))}><BookOpen size={13} /><span className="hidden min-[1440px]:inline">{t("speech.dictionary")}</span></button>
            </>}
          </div>
          {!simple && <button onClick={() => void castCharacters()} disabled={casting} className={bar} {...named(t("speech.castCharactersHint"))}>{casting ? <Loader2 size={13} className="animate-spin" /> : <Drama size={13} />}<span className="hidden min-[1700px]:inline">{t("speech.castCharacters")}</span></button>}
        </div>
        <div data-story-menu="" className="ml-auto md:ml-0">
        <EditorMore items={[
          { icon: Settings2, label: t("speech.projectSettings"), act: () => setSettings(true), narrowOnly: true },
          { icon: FileText, label: t("speech.textReplace"), act: () => void afterSave("replace", () => setTextDialog(true)) },
          { icon: BookOpen, label: t("pr036reset.title"), act: model.openStory, disabled: model.storyBlocked },
          { icon: Search, label: t("search.open"), act: () => setSearching((v) => !v), narrowOnly: true },
          { icon: ChartGantt, label: t("timeline.open"), act: () => setTimelineOpen((v) => !v), narrowOnly: !simple },
          { icon: BookOpen, label: t("speech.dictionary"), act: () => setDictionary(true), narrowOnly: !simple },
          { icon: Drama, label: t("speech.castCharacters"), act: () => void castCharacters(), disabled: casting, narrowOnly: !simple },
          { icon: Users, label: t("speech.cast"), act: () => setCastOpen((v) => !v), belowLarge: true },
          { icon: ListChecks, label: t("lint.open"), act: () => void afterSave("lint", () => setLinting(true)) },
          { icon: History, label: t("history.open"), act: () => setHistory(true) },
          { icon: Wand2, label: selected.length ? t("enrich.runSelected", { n: selected.length }) : t("enrich.run"), act: () => void enrich(selected.length ? selected : null), disabled: enriching || suspended },
          { icon: Wand2, label: selected.length ? t("enrich.punctSelected", { n: selected.length }) : t("enrich.punct"), act: () => void enrich(selected.length ? selected : null, "punctuation"), disabled: enriching || suspended },
          { icon: PenLine, label: t("enrich.extend"), act: () => setAsking({ mode: "extend", error: null }), disabled: enriching || !blocks.some(b => !b.hidden && b.text.trim()) },
          ...(selected.length ? [{ icon: PenLine, label: t("enrich.rewriteSelected", { n: selected.length }), act: () => setAsking({ mode: "rewrite" as const, error: null }), disabled: enriching || suspended }] : []),
          { icon: MessagesSquare, label: selected.length ? t("speech.splitSpeechSelected", { n: selected.length }) : t("speech.splitSpeech"), act: () => void splitSpeech(selected.length ? selected : null), disabled: splitting || !blocks.length || suspended },
          ...(project.book ? [{ icon: BookUp, label: t("book.rebuildOpen"), act: () => bookFile.current?.click() }] : []),
          { icon: SpellCheck, label: t("speech.stressAll"), act: () => void stressBlocks(null), disabled: !!stressing || !blocks.length },
          { icon: Sparkles, label: t("speech.voiceAll"), act: () => void runSynth({ force: true }), disabled: !!job },
          { icon: Download, label: t("speech.export"), act: () => setExporting(true), narrowOnly: true },
        ]} />
        </div>
      </div>
      {!simple && (
        <section aria-label={t("issue047.stagesTitle")} className="shrink-0 border-b border-[var(--color-border)] bg-[var(--color-surface)]/40">
          <div className="flex flex-wrap items-center gap-1.5 px-3 md:px-5 py-2">
            <ol className="flex flex-wrap items-center gap-1">
              {BOOK_STAGES.map((stage, index) => (
                <li key={stage} className="flex items-center gap-1">
                  {index > 0 && <span aria-hidden="true" className="h-px w-3 bg-[var(--color-border)]" />}
                  <button type="button" data-book-stage={stage} aria-pressed={stageView?.stage === stage}
                    onClick={() => openBookStage(stage)}
                    className={`inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] ${stageView?.stage === stage ? "border-[var(--color-accent)] text-[var(--color-text)]" : "border-transparent text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
                    {stageIcon(stage)}
                    <span>{stageTitle(stage)}</span>
                    <span className="tabnum rounded bg-[var(--color-surface-2)] px-1 text-[10px] text-[var(--color-muted)]">{countText(stageCount(stage))}</span>
                  </button>
                </li>
              ))}
            </ol>
            {returnSelection.length > 0 && (
              <button type="button" data-return-selection="" onClick={returnToSelection}
                className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border)] px-2 py-1 text-[11px] text-[var(--color-muted)] hover:border-[var(--color-accent)] hover:text-[var(--color-text)]">
                <ArrowLeft aria-hidden="true" size={11} />{t("issue047.returnSelection")}
              </button>
            )}
          </div>
          {stageView && (() => {
            const ids = bookStages.ids[stageView.fact];
            const total = ids.length;
            const current = stageResultIndex >= 0 ? stageResultIndex + 1 : 0;
            return (
              <div role="group" aria-label={stageTitle(stageView.stage)} className="flex flex-wrap items-center gap-1.5 border-t border-[var(--color-border)] px-3 md:px-5 py-1.5 text-[11px]">
                {STAGE_FACTS[stageView.stage].map((fact) => stageFactButton(fact, stageView.stage))}
                {bookStages.ids.hidden.length > 0 && stageFactButton("hidden", stageView.stage)}
                {bookStages.ids.skipped.length > 0 && stageFactButton("skipped", stageView.stage)}
                <div className="ml-auto flex items-center gap-1.5">
                  {total > 0 ? (
                    <>
                      <button type="button" data-stage-prev="" aria-label={t("issue047.previousResult")} onClick={() => stepStageResult(-1)} className="grid h-6 w-6 place-items-center rounded border border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"><ArrowLeft aria-hidden="true" size={11} /></button>
                      <span className="tabnum whitespace-nowrap text-[var(--color-muted)]">{t("issue047.blockResults", { current: countText(current), total: countText(total) })}</span>
                      <button type="button" data-stage-next="" aria-label={t("issue047.nextResult")} onClick={() => stepStageResult(1)} className="grid h-6 w-6 place-items-center rounded border border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"><ArrowLeft aria-hidden="true" size={11} className="rotate-180" /></button>
                    </>
                  ) : <span className="text-[var(--color-muted)]">{t("issue047.noResults")}</span>}
                  {stageView.stage === "preparation" && (
                    <button type="button" onClick={() => { setCastOpen(true); document.getElementById("speech-cast")?.scrollIntoView({ block: "nearest" }); }}
                      className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border)] px-2 py-1 text-[var(--color-muted)] hover:border-[var(--color-accent)] hover:text-[var(--color-text)]">
                      <Users aria-hidden="true" size={11} />{t("speech.cast")}
                    </button>
                  )}
                  {stageView.stage === "export" && (
                    <button type="button" onClick={() => setExporting(true)}
                      className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border)] px-2 py-1 text-[var(--color-muted)] hover:border-[var(--color-accent)] hover:text-[var(--color-text)]">
                      <Download aria-hidden="true" size={11} />{t("speech.export")}
                    </button>
                  )}
                </div>
                {stageView.stage === "preparation" && bookStages.ids.unchecked.length > 0 && (
                  <p className="basis-full text-[11px] text-[var(--color-muted)]">{t("issue047.uncheckedHint")}</p>
                )}
              </div>
            );
          })()}
        </section>
      )}
      {simple && (
        <StepBar steps={[
          { id: "text", done: blocks.some((b) => b.text.trim()), run: () => { const first = blocks[0]; if (first) revealBlock(first.id, { focus: true }); } },
          { id: "voices", done: blocks.length > 0 && blocks.every((b) => voiceOf(project, b) !== null || engines?.find((e) => e.id === engineOf(project, b))?.needs_voice === false), run: () => { setCastOpen(true); document.getElementById("speech-cast")?.scrollIntoView({ block: "nearest" }); } },
          { id: "voice", done: (counts.ready ?? 0) > 0 && (counts.ready ?? 0) >= blocks.length - (counts.skipped ?? 0), run: () => { if (!job) void runSynth({}); } },
          { id: "export", done: exported, run: () => setExporting(true) },
        ]} />
      )}
      {simple && returnSelection.length > 0 && (
        <div className="shrink-0 border-b border-[var(--color-border)] px-3 md:px-5 py-1.5">
          <button type="button" data-return-selection="" onClick={returnToSelection}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--color-border)] px-2 py-1 text-[11px] text-[var(--color-muted)] hover:border-[var(--color-accent)] hover:text-[var(--color-text)]">
            <ArrowLeft aria-hidden="true" size={11} />{t("issue047.returnSelection")}
          </button>
        </div>
      )}

      {selected.length > 0 && !suspended && (
          <SelectionToolbar key={pid} count={countText(selected.length)} emotions={emotions} setEmotion={setEmotion}
            onApprove={() => markReview(selected, "approved")}
            onVoice={() => void runSynth({ ids: selected, force: true })} busy={!!job || !selected.every(model.canAssign)}
            onStress={() => void stressBlocks(selected)}
            canSpell={canSpell} spelling={spelling} onSpell={() => void spellSelection()}
            onHideShow={() => edit((p) => {
              const all = blockList(p).filter((b) => selected.includes(b.id));
              const hide = all.some((b) => !b.hidden);
              all.forEach((b) => { b.hidden = hide; });
              return p;
            })}
            onDelete={() => {
              edit((p) => {
                for (const c of p.chapters) c.blocks = c.blocks.filter((b) => !selected.includes(b.id));
                if (!blockList(p).length) {
                  if (!p.chapters.length) p.chapters.push({ id: newId(), title: "", blocks: [] });
                  p.chapters[0].blocks.push({ id: newId(), speaker: t("speech.narrator"), voice: null, text: "", direction: "", pause_ms: null, hidden: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null });
                }
                return p;
              });
              setSelected([]);
            }}
            onSelectAll={() => setSelected(blocks.map((b) => b.id))}
            onClear={() => {
              const checked = document.querySelectorAll<HTMLInputElement>('[data-block-scroll] input[type="checkbox"]:checked');
              const checkbox = Array.from(checked).find(input => input.getAttribute("aria-label") === t("speech.selectBlock"));
              setSelected([]);
              checkbox?.focus();
            }} />
      )}
      {musicOpen && <MusicDialog pid={pid} tracks={(project.tracks ?? []).map((tr) => ({ id: tr.id, name: tr.name }))} flush={flushStrict} onClose={() => setMusicOpen(false)} onDone={() => { setMusicOpen(false); reload(); }} />}
      {searching && (
        <SearchReplace blocks={blocks} onClose={() => { setSearching(false); setFound({ re: null, current: null }); }} onFound={onFound}
          onJump={(id) => revealBlock(id)}
          onReplace={(changes) => edit((p) => { for (const b of blockList(p)) if (changes[b.id] !== undefined) b.text = changes[b.id]; return p; })} />
      )}
      {previewStatus}
      {model.proposalDialog && <EditProposal key={model.proposalDialog.plan.plan_id} {...model.proposalDialog} />}
      <div className="relative flex-1 min-h-0 flex">
        <aside id="speech-cast" aria-labelledby="speech-cast-title"
          className={`${castOpen ? "absolute inset-y-0 left-0 z-20 flex bg-[var(--color-surface)] shadow-xl" : "hidden"} lg:static lg:flex lg:shadow-none w-64 min-h-0 shrink-0 flex-col border-r border-[var(--color-border)]`}>
          <h2 id="speech-cast-title" className="flex shrink-0 items-center gap-1.5 border-b border-[var(--color-border)] px-4 py-3 text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)]">
            <Users size={12} aria-hidden="true" />{t("speech.castWithCount", { n: countText(speakers.length) })}
          </h2>
          <div role="group" aria-labelledby="speech-cast-title" tabIndex={0} className="min-h-0 flex-1 overflow-y-auto overscroll-contain [scrollbar-gutter:stable] p-4 space-y-3">
            <label className="block text-[11px] text-[var(--color-muted)]">{t("speech.projectVoice")} <Hint text={t("hint.projectVoice")} />
              <VoicePicker engine={project.settings.engine} value={project.settings.voice} onChange={(v) => edit((p) => { p.settings.voice = v; return p; })} label={t("speech.projectVoice")}
                className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1.5 text-[12px]" />
            </label>
            <label className="flex items-start gap-2 text-[12px] cursor-pointer">
              <input type="checkbox" checked={!!project.settings.one_voice} onChange={(e) => editEngine((p) => { p.settings.one_voice = e.target.checked; return p; })} className="mt-0.5 w-3.5 h-3.5 accent-[var(--color-accent)]" />
              <span>{t("speech.oneVoice")} <Hint text={t("speech.oneVoiceHint")} /></span>
            </label>
            <Tip text={t("speech.autoCastHint")} className="flex">
              <button onClick={() => void autoCast()} disabled={picking || !speakers.length || !!project.settings.one_voice}
                className="flex-1 inline-flex items-center justify-center gap-1.5 px-2 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">
                {picking ? <Loader2 size={13} className="animate-spin" /> : <Wand2 size={13} />}{t("speech.autoCast")}
              </button>
            </Tip>
            <EnsembleCast key={pid} pid={pid} project={project} engines={engines} edit={edit}
              flushStrict={flushStrict} isCurrent={model.isDiagnosticCurrent} onError={setJobError} />
            <CastRoles key={`roles-${pid}`} project={project} model={model}>
            {s => <>
              <Hint text={t("hint.castCard")} />
              <VoicePicker mannerSpeaker={s} engine={project.cast_engines?.[s] || project.settings.engine} value={project.cast[s] ?? null} onChange={(v) => castVoice(s, v)} inherit={t("speech.voiceAsProject")} label={t("speech.voiceFor", { speaker: s })}
                className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1.5 text-[12px]" />
              <EngineSelect value={project.cast_engines?.[s] ?? null} projectEngine={project.settings.engine} inheritEngine={project.settings.engine} voice={project.cast[s] || project.settings.voice || null} lang={project.settings.lang}
                onChange={(e, v) => editEngine((p) => { const all = { ...(p.cast_engines ?? {}) }; if (e) all[s] = e; else delete all[s]; p.cast_engines = all; if (v) p.cast[s] = v; else if (v === null) delete p.cast[s]; return p; })}
                inherit={t("speech.engineAsProject")} label={t("speech.engineFor", { speaker: s })}
                className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1 text-[11px] text-[var(--color-muted)]" />
              <div className="mt-1">
                <OwnParams pid={pid} oneVoice={project.settings.one_voice} engine={project.cast_engines?.[s] || project.settings.engine} value={project.cast_params?.[s]} inherited={project.settings.params} label={t("speech.ownParamsSpeaker")}
                  onChange={(v) => edit((p) => { const all = { ...(p.cast_params ?? {}) }; if (v) all[s] = v; else delete all[s]; p.cast_params = all; return p; })} />
              </div>
              <select value={project.cast_fx?.[s] ?? ""} onChange={(e) => edit((p) => { const all = { ...(p.cast_fx ?? {}) }; if (e.target.value) all[s] = e.target.value; else delete all[s]; p.cast_fx = all; return p; })} aria-label={t("speech.voiceFxFor", { speaker: s })}
                className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-1.5 py-1 text-[11px] text-[var(--color-muted)]">
                <option value="">{t("speech.voiceFx_none")}</option>
                {VOICE_FX.map((f) => <option key={f} value={f}>{t(`speech.voiceFx_${f}`)}</option>)}
              </select>
              <div className="mt-1 grid grid-cols-1 gap-1">
                <select value={project.characters?.[s]?.gender ?? ""} onChange={(e) => setCharacter(s, { gender: e.target.value as VoiceGender })} aria-label={t("speech.characterGender", { speaker: s })}
                  className="min-w-0 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-1.5 py-1 text-[11px] text-[var(--color-muted)]">
                  {(["", "female", "male"] as const).map((g) => <option key={g} value={g}>{g ? t(`voices.gender_${g}`) : t("speech.genderAny")}</option>)}
                </select>
                <select value={project.characters?.[s]?.age ?? ""} onChange={(e) => setCharacter(s, { age: e.target.value as VoiceAge })} aria-label={t("speech.characterAge", { speaker: s })}
                  className="min-w-0 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-1.5 py-1 text-[11px] text-[var(--color-muted)]">
                  {(["", "child", "teen", "adult", "senior"] as const).map((a) => <option key={a} value={a}>{a ? t(`voices.age_${a}`) : t("speech.ageAny")}</option>)}
                </select>
              </div>
            </>}
            </CastRoles>
          </div>
        </aside>
        <div data-block-scroll className="flex-1 min-w-0 overflow-y-auto px-4 py-4">
          {error && <ErrorNote text={error} />}
          {jobError && <ErrorNote text={jobError} onClose={() => setJobError(null)} />}
          <input ref={bookFile} type="file" accept=".epub,.fb2,.pdf,.docx,.html,.htm,.md,.txt" hidden onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) void openEditedBook(f); }} />
          {note && (
            <div role="status" className="mb-3 px-3 py-2 rounded-lg border border-[var(--color-border)] text-[12px] text-[var(--color-muted)] flex items-center gap-2">
              <span className="flex-1 min-w-0">{note}</span>
              <button onClick={() => setNote(null)} className="p-0.5 rounded hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={13} /></button>
            </div>
          )}
          {stressMissing && (
            <div role="alert" className="mb-3 px-3 py-2 rounded-lg border border-[var(--color-warn)]/40 text-[12px] text-[var(--color-warn)] flex flex-wrap items-center gap-2">
              <span className="flex-1 min-w-0">{t("speech.stressMissing")}</span>
              <button onClick={() => { setStressMissing(false); openSettings("models"); }} className="px-2 py-1 rounded-md border border-[var(--color-warn)]/60 hover:bg-[var(--color-warn)]/10">{t("speech.openModels")}</button>
            </div>
          )}
          {(blocks.length >= 20 || shownState !== "all" || shownReview !== "all" || filterQuery.trim() !== "" || outsideList) && (
            <div className="max-w-4xl mx-auto mb-2 flex flex-wrap items-center gap-2 text-[12px]">
              <label className="inline-flex items-center gap-1.5 text-[var(--color-muted)]">{t("speech.filterStatus")}
                <select value={shownState} onChange={(e) => { setShownState(e.target.value as StatusFilter); setMatchAt(0); }} className="bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-1.5 py-1 text-[12px]">
                  {STATUS_FILTERS.map((f) => <option key={f} value={f}>{t(`speech.filter_${f}`, { n: countText(countOf(f)) })}</option>)}
                </select>
              </label>
              <input ref={filterInput} autoFocus={outsideList && !panelBlock} value={filterQuery} onChange={(e) => { setFilterQuery(e.target.value); setMatchAt(0); }} placeholder={t("speech.filterSearch")}
                aria-label={t("speech.filterSearch")} className="flex-1 min-w-[140px] max-w-xs bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]" />
              {visibleRows.length > 0 ? (
                <div className="inline-flex items-center gap-1">
                  <button onClick={() => jumpMatch(-1)} aria-label={t("speech.filterPrev")} className="px-1.5 py-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]">‹</button>
                  <span className="tabnum text-[var(--color-muted)]">{Math.min(matchAt + 1, visibleRows.length).toLocaleString(i18n.language)} / {visibleRows.length.toLocaleString(i18n.language)}</span>
                  <button onClick={() => jumpMatch(1)} aria-label={t("speech.filterNext")} className="px-1.5 py-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]">›</button>
                </div>
              ) : (
                <button onClick={outsideList ? returnToBlock : resetFilters} className="px-2 py-1 rounded-md border border-[var(--color-border)] text-[var(--color-muted)] hover:border-[var(--color-accent)]">{t("speech.filterReset")}</button>
              )}
            </div>
          )}
          {blocks.some((b) => b.review) && (
            <div className="max-w-4xl mx-auto mb-2 flex items-center gap-2 text-[12px]">
              <label className="inline-flex items-center gap-1.5 text-[var(--color-muted)]">{t("review.show")}
                <select value={shownReview} onChange={(e) => { setShownReview(e.target.value as typeof shownReview); setMatchAt(0); }} className="bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-1.5 py-1 text-[12px] text-[var(--color-text)]">
                  {(["all", "none", "approved", "fix"] as const).map((r) => <option key={r} value={r}>{t(`review.filter_${r}`, { n: countText(r === "all" ? blocks.length : blocks.filter((b) => (r === "none" ? !b.review : b.review === r)).length) })}</option>)}
                </select>
              </label>
            </div>
          )}
          <div className="max-w-4xl mx-auto mb-2">
            <button type="button" onClick={addLastBlock} className="min-h-9 rounded-lg border border-[var(--color-border)] px-3 py-1.5 text-[12px] hover:border-[var(--color-accent)]">+ {t("castActions.addBlock")}</button>
          </div>
          <DndContext key={pid} sensors={sensors} collisionDetection={blockCollision}
            onDragPending={onDragPending} onDragAbort={clearDrag} onDragStart={onDragStart}
            onDragOver={onDragOver} onDragEnd={onDragEnd} onDragCancel={clearDrag}
            accessibility={{ announcements, screenReaderInstructions: { draggable: t("speech.dragInstructions") } }}>
          {project.chapters.map((c) => {
            const shown = c.blocks.filter((b) => shownIds.has(b.id) && !(outsideList && b.id === panel));
            if (!shown.length) return null;
            const chapterVoice = chapterVoiceEngine(project, c);
            return (
            <SortableContext key={c.id} items={chapterItemIds.get(c.id) ?? []} strategy={verticalListSortingStrategy}>
            <section className="max-w-4xl mx-auto">
              {project.chapters.length > 1 && (
                <div className="mt-4 mb-2 flex flex-wrap items-center gap-2">
                  <h2 className="text-[13px] font-semibold text-[var(--color-muted)]">{c.title || t("speech.chapter")}</h2>
                  {chapterVoice && <ChapterVoicePicker key={chapterVoice} model={model} chapter={c} engine={chapterVoice} errorText={errorText} />}
                </div>
              )}
              <ol className="space-y-0.5">
                {shown.map((b) => {
                  const index = blockIndex.get(b.id) ?? 0;
                  const rendering = !!job && runCovers(job, b, stateOf(b));
                  const note = notes[b.id];
                  const state = stateOf(b);
                  const row = () => <Fragment key={b.id}>
                    <BlockRow key={b.id} speakers={speakers} pid={pid} engine={engineOf(project, b)} projectEngine={project.settings.engine} projectLang={project.settings.lang} speakerEngine={project.cast_engines?.[b.speaker] || null} voice={voiceOf(project, b)} block={b} index={index} state={state} fit={project.status?.[b.id]?.fit} rendering={rendering} playing={playing === b.id} playingTake={playing === b.id ? playingTake : null} playhead={playing === b.id ? audio : undefined} simple={simple} variants={variantsFor(b)} inheritedParams={project.settings.one_voice || project.cast_params?.[b.speaker]?.inherit_sampling ? project.settings.params : project.cast_params?.[b.speaker] ?? project.settings.params}
                    oneVoice={project.settings.one_voice} adapterParent={voxParent(project.settings.params, project.cast_params?.[b.speaker])} tint={tintOf(b.speaker)}
                    dramaMode={project.settings.drama_ipa_mode}
                    dramaRevision={project.settings.drama_ipa_mode && model.isDiagnosticCurrent() ? snapshotRev(project) : undefined}
                    seed={panel === b.id ? blockSeed(project, b, model.isDiagnosticCurrent(), actions(b).patch, flushStrict, error => setJobError(errorText(error))) : undefined}
                    changeEngine={change => {
                      touchBlock(b.id);
                      editEngine(p => {
                        const at = locate(p, b.id);
                        if (at) patchReviewedBlock(p.chapters[at[0]].blocks[at[1]], change);
                        return p;
                      });
                    }}
                    stressing={!!stressing?.includes(b.id)} doubts={note && note.text === b.text ? note.words : []}
                    selected={selected.includes(b.id)} selecting={selected.length > 0} open={panel === b.id} side={wide ? side : null} a={actions(b)}
                    found={found.re} foundHere={found.current === b.id} />
                    {panel === b.id && engineOf(project, b) === "drama3" && <li className="px-3 py-2 text-[12px]">
                      <PreviousDialog pid={pid} project={project} chapter={c.id} block={b} flush={flushStrict} onChanged={reload} />
                    </li>}
                  </Fragment>;
                  if (blocks.length < LAZY_FROM) return row();
                  return <LazyBlock key={b.id} id={b.id} neighbors={neighbors} chars={b.text.length} keep={panel === b.id || playing === b.id || found.current === b.id || keptIds.has(b.id) || revealKeep === b.id} label={t("speech.blockN", { n: index + 1 })}>{row}</LazyBlock>;
                })}
              </ol>
            </section>
            </SortableContext>
            );
          })}
          </DndContext>
        </div>
        <aside ref={setSide} aria-label={t("speech.blockPanel")} className={`${wide && panel ? "block" : "hidden"} w-80 shrink-0 border-l border-[var(--color-border)] bg-[var(--color-surface)]/60 overflow-y-auto`}>
          {outsideList && (
            <div className="space-y-3 p-4 text-[12px]">
              <p role="status" className="text-[var(--color-muted)]">{t("r34stages.filtered")}</p>
              <button type="button" onClick={returnToBlock} className={bar}><ArrowLeft aria-hidden="true" size={13} />{t("r34stages.return")}</button>
            </div>
          )}
        </aside>
      </div>
      {timelineOpen && (
        <TimelineDecisionReload.Provider value={reload}>
        <ProjectTimeline pid={pid} speakers={speakers} tintOf={tintOf} textOf={(id) => blocks.find((b) => b.id === id)?.text ?? ""} refresh={saving ? undefined : project} onClose={() => setTimelineOpen(false)}
          cueTimed={project.settings.timeline}
          tracks={project.tracks ?? []}
          onTrackClip={(trackId, clipId, change) => edit((p) => {
            const clip = p.tracks?.find((tr) => tr.id === trackId)?.clips.find((c) => c.id === clipId);
            if (!clip) return p;
            if (change.start !== undefined) clip.start = Math.max(0, change.start);
            if (change.cut !== undefined) clip.cut = change.cut;
            if (change.mix) clip.mix = change.mix;
            return p;
          })}
          onTrack={(trackId, change) => edit((p) => {
            if (change.remove) { p.tracks = (p.tracks ?? []).filter((tr) => tr.id !== trackId); return p; }
            const track = p.tracks?.find((tr) => tr.id === trackId);
            if (!track) return p;
            if (change.gain_db !== undefined) track.gain_db = change.gain_db;
            if (change.muted !== undefined) track.muted = change.muted;
            return p;
          })}
          onAddFiles={(files, trackId) => void afterSave("tracks", async () => {
            await speechApi.tracksUpload(pid, files, trackId, "", null);
            reload();
          })}
          onMusic={() => setMusicOpen(true)}
          onPlayMedia={playMedia}
          onPlay={(id) => { const b = blocks.find((x) => x.id === id); if (b) playBlock(b, []); }}
          onMontage={(id, change: Montage) => {
            touchBlock(id);
            if (change.pause) touchBlock(change.pause.prev);
            edit((p) => {
            const at = locate(p, id);
            if (!at) return p;
            const b = p.chapters[at[0]].blocks[at[1]];
            if (change.mix) b.mix = change.mix;
            if (change.cut !== undefined) {
              const take = activeTake(b);
              if (take) take.cut = change.cut;
            }
            if (change.pause) {
              const before = locate(p, change.pause.prev);
              if (before) p.chapters[before[0]].blocks[before[1]].pause_ms = change.pause.ms;
            }
            if (change.shift !== undefined && b.start != null && b.end != null) {
              b.start = Math.max(0, b.start + change.shift);
              b.end = Math.max(b.start, b.end + change.shift);
            }
            return p;
            });
          }}
          onJump={(id) => revealBlock(id)}
          onChoose={(id, previous, choice: OverlapChoice) => edit((p) => {
            const at = locate(p, id);
            const before = locate(p, previous);
            if (!at || !before) return p;
            p.chapters[at[0]].blocks[at[1]].cut_previous = choice === "cut";
            if (choice === "join") p.chapters[before[0]].blocks[before[1]].pause_ms = 0;
            return p;
          })} />
        </TimelineDecisionReload.Provider>
      )}
      <Transport blocks={transportBlocks} audio={audio} playing={playing} paused={paused} waiting={waiting} waitAt={waitAt} rate={speed} start={selected[0] ?? blocks[0]?.id ?? null} tint={tintOf}
        continuous={continuous} audition={auditioning} onContinuous={toggleContinuous} timeline={timeline.entries} duration={timeline.total} onSeekProject={seekToProject}
        onPlay={listenFrom} onPause={pauseAudio} onResume={resumeAudio} onStop={stopAudio} onSkip={skip} onRate={changeRate} onShow={showBlock} onEdit={editSpoken} />
      {asking && <DirectorAsk mode={asking.mode} busy={enriching} error={asking.error}
        pid={pid} blocks={blocks} selected={selected}
        onRun={(text, minutes) => void direct(text, minutes)} onClose={() => setAsking(null)} />}
      {enriched && (
        <EnrichDialog changes={enriched.changes} refused={enriched.refused} mode={enriched.mode} onClose={() => setEnriched(null)}
          onApply={(kept) => { edit((p) => { for (const b of blockList(p)) { const c = kept.find((x) => x.id === b.id); if (c && b.text === c.before) b.text = c.after; } return p; }); setEnriched(null); }} />
      )}
      {history && <HistoryDialog key={`history-${pid}`} pid={pid} level={project.settings.loudness} onClose={() => setHistory(false)}
        access={model.historyAccess} canAssign={model.canAssign} onRepeat={row => {
          if (model.historyAccess(row) || !model.canAssign(row.block)) return;
          setHistory(false);
          void runSynth({ ids: [row.block], force: true, seed: row.seed });
        }} />}
      {dictionary && <DictionaryDialog pid={pid} project={project} onSaved={onDictionarySaved} onClose={() => setDictionary(false)} />}
      {recast && (
        <RecastDialog speaker={recast.speaker} from={project.cast[recast.speaker] ?? null} to={recast.to} blocks={castBlocks(recast.speaker)} engine={project.settings.engine}
          onApply={(revoice) => {
            const ids = castBlocks(recast.speaker).map((b) => b.id);
            setCast(recast.speaker, recast.to);
            setRecast(null);
            if (revoice) void runSynth({ ids, force: true });
          }}
          onClose={() => setRecast(null)} />
      )}
      {settings && <ProjectSettings pid={pid} project={project} onChange={editEngine} onClose={() => setSettings(false)} />}
      {(() => {
        const target = fragment && model.canAssign(fragment) ? blocks.find((b) => b.id === fragment) : null;
        return target ? <FragmentRevoice pid={pid} block={target} engine={engineOf(project, target)} follow={(jobId) => followJob(jobId, "synth")}
          onClose={() => setFragment(null)} onDone={() => { setFragment(null); reload(); }} onWarn={(message) => setJobError(message)} /> : null;
      })()}
      {textDialog && <ProjectTextDialog blocked={!!model.conflict} hasBlocks={blocks.length > 0} onClose={() => setTextDialog(false)}
        onReplace={async (body) => { await replace(() => speechApi.replaceText(pid, body)); setTextDialog(false); setSelected([]); }} />}
      {comparing && model.canAssign(comparing) && blockList(project).some((b) => b.id === comparing) && (
        <EngineAB pid={pid} project={project} block={blockList(project).find((b) => b.id === comparing)!} onClose={() => setComparing(null)} onReload={reload}
          onPick={(change) => actions(blocks[blockIndex.get(comparing)!]).patch(change)} />
      )}
      {quality && <QualityReport pid={pid} blocks={blocks} onClose={() => setQuality(false)} onChanged={reload}
        flushStrict={flushStrict} strictness={project.settings.qc.strictness}
        diagnosticStatus={project.status} diagnosticActivity={model.diagnosticActivity} isDiagnosticCurrent={model.isDiagnosticCurrent}
        onJump={showBlock} />}
      {linting && <LintDialog pid={pid} blocks={blocks} onClose={() => setLinting(false)} onJump={showBlock} />}
      {exporting && <ExportDialog pid={pid} project={project} onChange={edit} flush={flushStrict} onClose={() => setExporting(false)} onVoiceMissing={(ids) => { setExporting(false); void runSynth({ ids, force: true }); }} onDone={(file) => { setExported(true); pushActivity(t("speech.exported", { file }), "done"); }} />}
      {menu && menuTarget && (
        <>
          <div className="fixed inset-0 z-[75]" onMouseDown={() => setMenu(null)}
            onContextMenu={(e) => { e.preventDefault(); setMenu(null); }} />
          <div ref={menuRef} role="menu" aria-label={t("speech.blockMenu")}
            style={{ left: menu.left, top: menu.top, maxWidth: window.innerWidth / zoom - menu.left, maxHeight: window.innerHeight / zoom - menu.top }}
            onKeyDown={e => {
              e.stopPropagation();
              if (e.key === "Tab") { setMenu(null); return; }
              if (e.altKey || e.ctrlKey || e.metaKey || e.nativeEvent.isComposing) {
                if (e.key === "Enter" || e.key === " ") e.preventDefault();
                return;
              }
              const items = Array.from(e.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
              const index = items.findIndex(item => item === e.target);
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                if (!e.repeat && index >= 0) items[index].click();
                return;
              }
              if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(e.key)) return;
              e.preventDefault();
              const next = e.key === "Home" ? 0 : e.key === "End" ? items.length - 1
                : (index + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
              items[next]?.focus();
            }}
            className="fixed z-[76] w-56 overflow-y-auto overscroll-contain wrap-anywhere rounded-lg glass-panel border border-[var(--color-border)] p-1 space-y-0.5 text-[12px] shadow-xl">
            <button role="menuitem" disabled={!activeTake(menuTarget) && playing !== menuTarget.id} className={menuItem} onClick={() => { setMenu(null); actions(menuTarget).play(); }}>
              <Play size={13} />{playing === menuTarget.id ? t("voices.stop") : t("voice.preview")}
            </button>
            <button role="menuitem" className={menuItem} disabled={!assignMenu} onClick={() => { setMenu(null); void runSynth({ ids: menuPresent, force: true }); }}>
              <Sparkles size={13} />{t("speech.voiceBlock")}
            </button>
            <div className="my-1 border-t border-[var(--color-border)]" />
            <button role="menuitem" className={menuItem} disabled={!menuPresent.length} onClick={() => { setMenu(null); cloneChosen(menuPresent); }}>
              <CopyPlus size={13} />{t("speech.cloneBlock")}
            </button>
            <button role="menuitem" className={menuItem} onClick={() => { setMenu(null); addNear(menu.id, "above"); }}>
              <ArrowLeft size={13} className="rotate-90" />{t("speech.addAbove")}
            </button>
            <button role="menuitem" className={menuItem} onClick={() => { setMenu(null); addNear(menu.id, "below"); }}>
              <ArrowLeft size={13} className="-rotate-90" />{t("speech.insertAfter")}
            </button>
            <div className="my-1 border-t border-[var(--color-border)]" />
            <button role="menuitem" className={menuItem} disabled={!canApprove} onClick={() => { setMenu(null); markReview(menuPresent, "approved"); }}>
              <Check size={13} />{t("review.approveSelected")}
            </button>
            <button role="menuitem" className={menuItem} disabled={!assignMenu} onClick={() => { setMenu(null); markReview(menuPresent, "fix"); }}>
              <Wrench size={13} />{t("speech.menuFix")}
            </button>
            <BlockTagMenu className={menuItem} target={menu.target} tags={model.menuTags}
              disabled={!menuPresent.length || !!model.conflict || !model.canAssign(menu.id) || !!actions(menuTarget).recording
                || menuTarget.review === "approved" || menuTarget.pinned != null || !menuTarget.text.trim()
                || (!!job && runCovers(job, menuTarget, stateOf(menuTarget)))
                || menu.target?.engine !== engineOf(project, menuTarget) || menu.target.source !== menuTarget.text}
              commit={text => { actions(menuTarget).setExpression(text); setMenu(null); }} />
            <button role="menuitem" className={`${menuItem} text-[var(--color-warn)]`} disabled={!menuPresent.length || blocks.length <= menuPresent.length}
              onClick={() => { setMenu(null); deleteChosen(menuPresent); }}>
              <Trash2 size={13} />{t("speech.deleteChosen", { n: countText(menuPresent.length) })}
            </button>
          </div>
        </>
      )}
    </main>
    </MannerHost>
    {model.storyDialog && <ConfirmDialog danger title={t("pr036reset.title")}
      message={t("pr036reset.message")} confirmLabel={t("pr036reset.confirm")}
      onCancel={model.storyDialog.cancel} onConfirm={model.storyDialog.confirm} />}
    {currentBook?.preview && <div ref={bookDialog} className="contents" data-book-escape-guard={currentBook.guardEscape}
      onClickCapture={event => rememberApplyOutcome(event.target)}>
      <BookImport preview={currentBook.preview} into={pid} beforeSubmit={beforeBookSubmit}
        onClose={closeBook} onCreated={bookCreated} />
    </div>}
    </BlockDictation>
  );
}
