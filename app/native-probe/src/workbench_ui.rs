slint::slint! {
    export {ActivityPattern} from "action_button.slint";
    import {CheckBox} from "check_box.slint";
    import {LiquidSwitch} from "liquid_switch.slint";
    import {SelectBox as ComboBox} from "select_box.slint";
    import {SelectPopup,SelectPopupHost} from "select_popup.slint";
    import {ContextMenu,ContextMenuHost} from "context_menu.slint";
    import {ToolHint,ToolHintHost} from "tool_hint.slint";
    import {SlimScrollView} from "slim_scrollbar.slint";
    import {ScrollView,ListView,TextEdit,VerticalBox,HorizontalBox,Palette,AboutSlint} from "std-widgets.slint";
    import {FormInput as LineEdit} from "form_input.slint";
    import {TerminalView,TerminalRenameBody,TerminalCell,TerminalTab,CompletionRow} from "terminal_view.slint";
    import {DesktopTool} from "desktop_tool.slint";
    import {SettingsTab,SegmentedChoice,EnvironmentOption} from "settings_controls.slint";
    import {QuickConnect} from "quick_connect.slint";
    import {ColorPicker} from "color_picker.slint";
    import {DesktopView} from "desktop_view.slint";
    import {GlassSettings} from "glass_view.slint";
    import {BackgroundSettings,BackgroundCropView} from "background_view.slint";
    import {DeclarativeView,DeclBlock,DeclControl,DeclButton,DeclKpi,DeclTask,DeclTaskAction} from "declarative_view.slint";
    import {MonitorView,MonitorKpi,CoreRow,StorageRow,NetRow,FactRow} from "monitor_view.slint";
    import {AiView,AiConfigModalBody,AiDeleteConfirmBody,AiRenameSessionBody,AiDiffModalBody,AiModelSwitchConfirmBody,AiSessionItem,AiChannelTab,AiAttachmentItem,AiQueuedItem,AiFeedItem,AiFeedCard,AiFileChangeItem,AiDiffLineItem,AiFetchedModelItem,AiSkillRow} from "ai_view.slint";
    import {PluginsView,PluginCard} from "plugins_view.slint";
    import {FilesView,FileRow,FileArea} from "files_view.slint";
    import {ActionButton,ActionButton as Button,AppColors} from "action_button.slint";
    import {CapsuleMetrics} from "capsule_metrics.slint";
    import {MaterialPanel,NavButton,DeviceListItem,ConnectionBadge,WindowControls,WindowDragRegion} from "workbench_chrome.slint";
    export struct ChromeLayout {nav:float,drawer:float,drawer-x:float,settings-y:float,settings-opacity:float,settings-tab:float,page:float,dialog-y:float,dialog-opacity:float,advanced:float,connection-height:float,busy-phase:float,busy-wave:float,busy:float,select-phase:float,select-y:float,select-height:float}
    export struct MaterialRect {x:float,y:float,width:float,height:float,radius:float}
    import {LogsView,LogRow,LogFact} from "logs_view.slint";
    import {DevicesView,DeviceRow} from "devices_view.slint";
    export component Workbench inherits Window {
        callback notify(string);in property <string> toast-message;in-out property <bool> toast-open:false;
        callback select-popup-state(bool);
        property <float> toast-phase:root.toast-open?1:0;
        animate toast-phase {duration:AppColors.motion?(root.toast-open?280ms:180ms):0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        in-out property <bool> quick-open:false;in-out property <bool> quick-candidate:false;
        callback quick-submit();callback quick-cancel();callback quick-finished();
        property <float> quick-phase:root.quick-open?1:0;
        animate quick-phase {duration:AppColors.motion&&root.quick-open?180ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        changed quick-open=>{if root.quick-open{quick-view.focus-first();}else{main-focus.focus();}}
        changed quick-phase=>{if root.quick-phase==0&&!root.quick-open{main-focus.focus();}}
        in property <int> terminal-history-lines;
        in property <int> terminal-history-offset;
        in property <string> app-version;
        title:"PortCanvas · v"+root.app-version;
        icon:@image-url("../assets/portcanvas.png");
        preferred-width:1200px;preferred-height:820px;min-width:1000px;min-height:700px;
        default-font-family:root.native-macos?root.macos-font-family:root.windows-font-family;default-font-size:14px;
        in property <string> macos-font-family:"PingFang SC";changed macos-font-family=>{AppColors.macos-cjk-font=root.macos-font-family;}
        in property <string> windows-font-family:"";changed windows-font-family=>{AppColors.windows-ui-font=root.windows-font-family;}
        in property <bool> native-macos:false;changed native-macos=>{AppColors.macos=root.native-macos;}
        in property <bool> native-material:false;changed native-material=>{AppColors.native-material=root.native-material;}
        callback native-action(int);
        background:root.native-material?transparent:Palette.background;
        no-frame:root.window-is-fullscreen;
        init=>{Palette.color-scheme=ColorScheme.light;}
        pure callback tr(string,bool)->string;
        // Native children may evaluate before Rust installs the translation handler.
        tr(source,english)=>{return source;}
        public function focus-main(){main-focus.focus();}
        in-out property <bool> english:false;
        in-out property <int> page:0;
        property <bool> page-entering:false;property <float> page-phase:root.page-entering&&AppColors.motion?0:1;
        animate page-phase {duration:root.page-entering||!AppColors.motion?0ms:180ms;easing:cubic-bezier(0.16,1,0.3,1);}
        Timer {interval:AppColors.motion?16ms:1ms;running:root.page-entering;triggered=>{root.page-entering=false;}}
        in property <bool> observe-motion:false;
        property <float> observed-advanced;property <float> observed-connection;property <int> observed-busy-phase;property <int> observed-busy-wave;property <bool> observed-busy;
        in property <[DeviceRow]> devices;
        in property <[DeviceRow]> found;
        in-out property <string> selected-id;
        in-out property <string> device-name;
        in-out property <string> connected-device-name;
        in-out property <string> host;
        in-out property <string> port:"22";
        in-out property <string> username;
        in-out property <int> auth:0;
        in-out property <string> key-path;
        in-out property <string> password;
        in-out property <bool> remember:false;
        in-out property <bool> advanced:false;
        in property <string> settings-error;
        property <bool> third-party-open:false;
        in property <string> update-phase;in property <string> update-message;in property <string> update-version;in property <string> update-notes;
        in property <bool> update-busy;in property <float> update-progress;
        changed update-busy=>{root.material-controls();}
        callback update-action(string);callback update-changed();
        in property <bool> bg-video;
        in property <float> bg-picker-hue;in property <float> bg-picker-saturation;in property <float> bg-picker-brightness;
        in property <int> bg-picker-red;in property <int> bg-picker-green;in property <int> bg-picker-blue;
        in property <color> bg-picker-color;in property <color> bg-picker-hue-color;
        in-out property <string> bg-picker-hex;in property <string> bg-picker-error;
        callback bg-picker-change(float,float,float);callback bg-picker-rgb(int,int,int);callback bg-picker-hex-edited(string);callback bg-picker-response(bool);
        in-out property <bool> settings-open:false;
        // Prime the existing sheet's glyph/shadow caches in the first frame.
        // It remains below one opacity level and never opens the settings flow.
        in-out property <bool> settings-preparing:true;
        in-out property <int> settings-section:0;
        property <float> settings-progress:root.settings-open?1:0;
        in-out property <string> ai-delete-session-id:"";
        in-out property <string> ai-delete-session-title:"";
        in-out property <string> ai-rename-session-id:"";
        in-out property <string> ai-rename-session-title:"";
        changed ai-rename-session-id=>{if root.ai-rename-session-id!=""{ai-rename-body.focus();}}
        in-out property <string> terminal-rename-key:"";
        in-out property <string> terminal-rename-name:"";
        in-out property <string> terminal-rename-default:"";
        in-out property <bool> terminal-rename-had-custom:false;
        changed terminal-rename-key=>{if root.terminal-rename-key!=""{terminal-rename-body.focus();}}
        property <bool> terminal-rename-visible:root.terminal-rename-key!="";
        changed terminal-rename-visible=>{if !root.terminal-rename-visible&&!root.secondary-overlay-open{main-focus.focus();}}
        property <float> terminal-rename-progress:root.terminal-rename-visible?1:0;
        animate terminal-rename-progress {duration:AppColors.motion&&root.terminal-rename-visible?180ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        property <bool> ai-config-visible:root.page==10&&root.ai-configured&&root.ai-config-open;
        changed ai-config-visible=>{if root.ai-config-visible{ai-config-focus.focus();}else if !root.secondary-overlay-open{main-focus.focus();}}
        property <float> ai-config-progress:root.ai-config-visible?1:0;
        animate ai-config-progress {duration:AppColors.motion&&root.ai-config-visible?200ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        property <bool> ai-delete-visible:root.page==10&&root.ai-configured&&root.ai-delete-session-id!="";
        changed ai-delete-visible=>{if root.ai-delete-visible{ai-delete-focus.focus();}else if !root.secondary-overlay-open{main-focus.focus();}}
        property <float> ai-delete-progress:root.ai-delete-visible?1:0;
        animate ai-delete-progress {duration:AppColors.motion&&root.ai-delete-visible?180ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        property <bool> ai-rename-visible:root.page==10&&root.ai-configured&&root.ai-rename-session-id!="";
        changed ai-rename-visible=>{if !root.ai-rename-visible&&!root.secondary-overlay-open{main-focus.focus();}}
        property <float> ai-rename-progress:root.ai-rename-visible?1:0;
        animate ai-rename-progress {duration:AppColors.motion&&root.ai-rename-visible?180ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        property <bool> ai-diff-visible:root.page==10&&root.ai-configured&&root.ai-diff-open;
        changed ai-diff-visible=>{if root.ai-diff-visible{ai-diff-close.focus();}else if !root.secondary-overlay-open{main-focus.focus();}}
        property <float> ai-diff-progress:root.ai-diff-visible?1:0;
        animate ai-diff-progress {duration:AppColors.motion&&root.ai-diff-visible?200ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        in-out property <bool> ai-switch-model-open:false;
        in-out property <int> ai-switch-model-index:-1;
        in-out property <string> ai-switch-model-from:"";
        in-out property <string> ai-switch-model-to:"";
        property <bool> ai-switch-model-visible:root.page==10&&root.ai-configured&&root.ai-switch-model-open;
        changed ai-switch-model-visible=>{if root.ai-switch-model-visible{ai-switch-focus.focus();}else if !root.secondary-overlay-open{main-focus.focus();}}
        property <float> ai-switch-model-progress:root.ai-switch-model-visible?1:0;
        animate ai-switch-model-progress {duration:AppColors.motion&&root.ai-switch-model-visible?180ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        in property <AiFeedItem> ai-high-risk-approval;
        property <bool> ai-high-risk-visible:root.page==10&&root.ai-configured&&root.ai-high-risk-approval.approval-id!=""&&root.dialog-kind==0&&!root.settings-open&&!root.quick-open;
        changed ai-high-risk-visible=>{if root.ai-high-risk-visible{ai-high-risk-focus.focus();}else if !root.secondary-overlay-open{main-focus.focus();}}
        property <float> ai-glass-opacity:root.material-solid?1.0:clamp(root.bg-material,0,100)/100.0;
        property <bool> ai-has-wallpaper:root.bg-has-frame&&!root.bg-color-preview;
        property <color> ai-effective-bg:root.bg-color-preview?root.bg-picker-color:root.bg-custom?root.bg-color:AppColors.dark?#121418:#eef3fb;
        property <float> ai-panel-alpha:root.material-solid?1.0:(AppColors.dark?0.24:0.22)+(AppColors.dark?0.76:0.78)*root.ai-glass-opacity;
        property <color> ai-fade-color:AppColors.surface.mix(root.ai-effective-bg,root.ai-panel-alpha);
        // 10-bit modal mask ensures EVERY modal transition — including nested `true -> true`
        // overlays (e.g. a dialog opening over open Settings/AI config) — immediately clears
        // stale SelectPopup, ContextMenu, and AiModelEffortPicker popups!
        property <int> secondary-overlay-mask:
            (root.settings-open ? 1 : 0)
            + (root.quick-open ? 2 : 0)
            + (root.painted-dialog != 0 ? 4 : 0)
            + (root.ai-config-visible ? 8 : 0)
            + (root.ai-delete-visible ? 16 : 0)
            + (root.ai-rename-visible ? 32 : 0)
            + (root.terminal-rename-visible ? 64 : 0)
            + (root.ai-diff-visible ? 128 : 0)
            + (root.ai-switch-model-visible ? 256 : 0)
            + (root.ai-high-risk-visible ? 512 : 0);
        out property <bool> secondary-overlay-open:root.secondary-overlay-mask!=0;
        out property <bool> context-menu-open:ContextMenu.opened;
        out property <bool> select-popup-open:SelectPopup.opened;
        out property <bool> context-menu-dark-backdrop:ContextMenu.opened&&ContextMenu.dark-backdrop;
        function sync-adaptive-surface(){AppColors.adaptive-surface-dark=root.painted-dialog!=0&&root.painted-dialog!=14?root.dialog-on-dark:root.secondary-overlay-open?root.settings-on-dark:root.work-on-dark;}
        changed secondary-overlay-mask=>{if root.secondary-overlay-mask!=0{SelectPopup.opened=false;ContextMenu.opened=false;}root.sync-adaptive-surface();}
        changed painted-dialog=>{root.sync-adaptive-surface();}
        out property <bool> blur-workbench:!AppColors.macos&&!root.material-solid&&!root.native-hidden&&(root.settings-open||root.settings-progress>0||root.quick-open||(root.painted-dialog!=0&&root.painted-dialog!=14)||root.ai-config-visible||root.ai-config-progress>0||root.ai-delete-visible||root.ai-delete-progress>0||root.ai-rename-visible||root.ai-rename-progress>0||root.terminal-rename-visible||root.terminal-rename-progress>0||root.ai-diff-visible||root.ai-diff-progress>0||root.ai-switch-model-visible||root.ai-switch-model-progress>0||root.ai-high-risk-visible);
        animate settings-progress {duration:AppColors.motion&&root.settings-open?200ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        changed settings-progress=>{if root.settings-progress==0&&!root.settings-open{settings-entry.focus();}}
        property <bool> settings-entering:false;
        property <float> settings-content-phase:root.settings-entering&&AppColors.motion?0:1;
        animate settings-content-phase {duration:root.settings-entering||!AppColors.motion?0ms:220ms;easing:cubic-bezier(0.16,1,0.3,1);}
        Timer {interval:AppColors.motion?16ms:1ms;running:root.settings-entering;triggered=>{root.settings-entering=false;}}
        changed settings-section=>{root.settings-entering=true;root.settings-tab-synced(root.settings-section);if root.settings-section==1&&root.settings-open{root.refresh-logs();}if root.settings-section==2&&root.settings-open{root.ai-refresh-skills();}}
        in property <string> log-usage;in property <bool> log-usage-known:false;
        changed settings-open=>{SelectPopup.opened=false;ContextMenu.opened=false;root.bg-sync();root.material-controls();root.terminal-cancel-completion();if root.settings-open&&root.settings-section==1{root.refresh-logs();}if root.settings-open&&root.settings-section==2{root.ai-refresh-skills();}if root.settings-open{if root.settings-section==1{settings-storage.focus();}else if root.settings-section==2{settings-skills.focus();}else if root.settings-section==3{settings-about.focus();}else{settings-general.focus();}}else{settings-entry.focus();}}
        in-out property <bool> connection-details-open:false;
        changed busy=>{if root.busy{root.connection-details-open=true;}}
        in-out property <string> display:":0";
        in-out property <string> xauthority;
        in property <bool> system-busy:false;in property <bool> system-executing:false;in property <string> system-error;callback system-action(string);callback system-confirm(string,string);callback system-finished(string,string);
        in property <bool> busy:false;
        in property <bool> connected:false;
        in property <bool> discovering:false;
        in property <string> discovery-progress;
        in property <string> connection-status:"尚未连接设备";
        in property <int> connection-stage:-1;
        in property <string> connection-detail;
        in property <string> error;changed error=>{if root.error!=""{root.connection-details-open=true;}}
        in property <string> data-directory;
        in-out property <int> appearance:0;
        in-out property <int> theme:0;
        in property <bool> window-is-fullscreen:false;
        in property <bool> custom-caption:false;
        in property <bool> window-is-maximized:false;
        callback window-minimize();
        callback window-toggle-maximize();
        callback window-close();
        property <WindowDragRegion> desktop-drag-region;
        property <WindowDragRegion> decl-drag-region;
        property <length> body-top:header-panel.y+header-panel.height+12px;
        property <bool> window-drag-enabled:root.custom-caption&&root.can-interact&&!root.secondary-overlay-open&&!(root.desktop-expanded&&root.desktop-tools-open);
        out property <WindowDragRegion> window-drag-region:
            !root.window-drag-enabled
                ? {x:0,y:0,width:0,height:0}
                : root.decl-expanded ? root.decl-drag-region
                : root.desktop-expanded ? root.desktop-drag-region : {
                    x:header-drag.absolute-position.x/1px,y:0,
                    width:header-drag.width/1px,height:(header-drag.absolute-position.y+header-drag.height)/1px
                };
        out property <WindowDragRegion> brand-drag-region:
            !root.window-drag-enabled||root.stage-expanded
                ? {x:0,y:0,width:0,height:0}
                : {
                    x:header-panel.absolute-position.x/1px,y:0,
                    width:((root.update-phase=="available"?header-brand.absolute-position.x+header-brand.width:header-drag.absolute-position.x)-header-panel.absolute-position.x)/1px,
                    height:(header-brand.absolute-position.y+header-brand.height)/1px
                };
        in property <bool> native-hidden:false;
        in property <bool> native-focused:true;
        changed native-focused=>{root.material-controls();}
        in property <[FileRow]> file-local-rows;in property <[FileRow]> file-remote-rows;
        in property <[string]> file-drives;in-out property <int> file-drive-index:-1;callback files-drive(int);
        in-out property <FileArea> file-local-area;in-out property <FileArea> file-remote-area;
        in-out property <int> file-geometry-ticket;
        in property <int> file-drop-side:-1;in property <int> file-drop-row:-1;in property <string> file-drop-label;
        in-out property <string> file-local-path;in-out property <string> file-remote-path;
        in-out property <int> file-folder-side;in-out property <string> file-folder-name;
        in-out property <string> file-local-folder;in-out property <string> file-remote-folder;
        in property <string> file-local-message;in property <string> file-remote-message;
        in property <bool> file-local-loading;in property <bool> file-remote-loading;
        in property <bool> file-local-loaded;in property <bool> file-remote-loaded;
        in property <int> file-local-selected;in property <int> file-remote-selected;
        in property <bool> file-copy-path-enabled;
        in property <bool> file-mutating;in property <string> file-status;in property <string> file-current;in property <string> file-numbers;in property <string> file-error;
        in property <float> file-progress;in-out property <int> file-rate:0;
        callback files-sync();callback files-state-changed();callback files-action(int,string);
        callback files-choose(int,int,bool,bool);callback files-all(int,bool);callback files-open(int,int);
        callback files-load-result(int,string,string,string);callback files-confirm(string,string,bool,string);callback files-finished(string,string);
        in property <string> monitor-status;in property <int> monitor-status-phase;in property <string> monitor-host-summary;
        in property <[MonitorKpi]> monitor-kpis;in property <[CoreRow]> monitor-cores;in property <[StorageRow]> monitor-storage;
        in property <[NetRow]> monitor-networks;in property <[FactRow]> monitor-facts;
        in property <string> monitor-rx-rate:"—";in property <string> monitor-tx-rate:"—";in property <string> monitor-rtt:"—";
        in property <string> monitor-cpu-path;in property <string> monitor-memory-path;
        callback monitor-sync();callback monitor-refresh();callback monitor-plot-changed(float);callback monitor-metrics-result(string,string);
        in property <bool> ai-configured:false;
        in-out property <bool> ai-sidebar-open:true;
        in-out property <bool> ai-config-open:false;
        in property <[AiSkillRow]> ai-skill-dirs;
        in-out property <bool> ai-auto-review;
        callback ai-set-auto-review(bool);
        in property <bool> sandbox-ready;
        in property <bool> sandbox-supported;
        in property <bool> sandbox-imported;
        in property <bool> sandbox-busy;
        in-out property <bool> sandbox-enabled;
        in property <string> sandbox-path;
        in property <string> sandbox-status;
        callback set-sandbox(bool);
        callback import-sandbox();
        callback remove-sandbox();
        callback refresh-sandbox();
        in property <[AiSkillRow]> ai-skill-rows;
        in property <int> ai-skill-count;
        callback ai-refresh-skills();
        callback ai-add-skill-directory();
        callback ai-skill-action(string,int,bool);
        in property <bool> ai-streaming:false;
        in property <bool> ai-fetching-models:false;
        in property <string> ai-status;
        in property <string> ai-error;
        in property <[AiChannelTab]> ai-channels;
        in property <string> ai-edit-channel-id;
        in property <[string]> ai-preset-names;
        in-out property <int> ai-edit-preset-index:0;
        in-out property <int> ai-edit-protocol:0;
        in-out property <string> ai-edit-name;
        in-out property <string> ai-edit-base-url;
        in-out property <string> ai-edit-api-key;
        in property <bool> ai-edit-has-saved-key:false;
        in property <string> ai-edit-key-hint;
        in-out property <string> ai-edit-model;
        in-out property <string> ai-model-filter;
        in property <[AiFetchedModelItem]> ai-fetched-models;
        in property <int> ai-enabled-model-count:0;
        in property <int> ai-total-fetched-model-count:0;
        in property <string> ai-default-workspace;
        in property <string> ai-config-message;
        in property <string> ai-config-error;
        in property <bool> ai-edit-is-default:false;
        in property <bool> ai-can-delete-channel:false;
        in property <[AiSessionItem]> ai-sessions;
        in property <string> ai-active-session-id;
        in property <string> ai-active-session-title;
        in property <string> ai-session-workspace;
        in property <string> ai-session-workspace-name;
        in property <string> ai-install-dir-summary;
        in property <[string]> ai-model-options;
        in-out property <int> ai-model-option-index:0;
        in-out property <int> ai-reasoning-effort:1;
        in-out property <int> ai-permission-mode:2;
        in property <[AiAttachmentItem]> ai-attachments;
        in property <[AiQueuedItem]> ai-queued-messages;
        in property <[AiFeedItem]> ai-feed;
        in property <[AiFileChangeItem]> ai-file-changes;
        in-out property <bool> ai-diff-open:false;
        in property <string> ai-diff-turn-id;
        in property <string> ai-diff-summary-title;
        in property <string> ai-diff-added-text;
        in property <string> ai-diff-removed-text;
        in property <bool> ai-diff-reverted:false;
        in property <[AiFileChangeItem]> ai-diff-files;
        in property <string> ai-diff-selected-path;
        in property <[AiDiffLineItem]> ai-diff-lines;
        in-out property <string> ai-draft;
        in property <int> ai-scroll-revision:0;
        in property <string> ai-tps-text;
        in property <string> ai-cache-hit-text;
        in property <string> ai-context-percent-text;
        in property <string> ai-context-arc-path;
        in property <int> ai-context-tone:0;
        in property <string> ai-context-tooltip;
        in property <bool> ai-compacting:false;
        callback ai-sync();callback ai-preset-changed(int);callback ai-protocol-changed(int);
        callback ai-select-channel(string);callback ai-new-channel();callback ai-delete-channel(string);callback ai-set-default-channel(string);
        callback ai-clear-key();callback ai-fetch-models();callback ai-toggle-fetched-model(string);callback ai-clear-visible-models();callback ai-model-filter-changed(string);
        callback ai-pick-default-workspace();callback ai-save-config(bool);
        callback ai-new-session();callback ai-select-session(string);callback ai-rename-session(string,string);callback ai-delete-session(string);
        callback ai-terminal-preview(string,string,string)->string;
        callback ai-ensure-terminal(string,string);
        callback ai-plugin-state(string)->string;
        callback ai-invoke-plugin(string,string,string,string,string)->string;
        callback ai-frame-preview(string,string)->image;
        callback ai-toggle-pin-session(string);callback ai-refresh-session-times();
        callback ai-pick-session-workspace();callback ai-open-session-workspace();callback ai-reset-session-workspace();
        callback ai-select-model-option(int);callback ai-confirm-model-switch(int);callback ai-set-reasoning-effort(int);callback ai-set-permission-mode(int);callback ai-respond-permission-mode(bool);
        callback ai-open-diff(string,string);callback ai-select-diff-file(string);callback ai-revert-turn(string);
        callback ai-attach-files();callback ai-attach-folder();
        callback ai-slash-suggestions(string,bool)->[string];
        pure callback ai-slash-name(string)->string;
        in-out property <int> ai-composer-focus-ticket;callback ai-remove-attachment(string);
        callback ai-send();callback ai-send-quick-prompt(string);callback ai-stop();
        callback ai-steer-queued(string);callback ai-edit-queued(string);callback ai-delete-queued(string);
        callback ai-toggle-item(string);callback ai-copy-text(string);callback ai-resend-message(string,string) -> bool;callback ai-respond-approval(string,int);callback ai-stop-terminal-command();callback ai-compact();
        pure callback ai-step-turn(int,int)->int;
        ai-step-turn(cur,dir)=>{return -1;}
        in-out property <bool> ai-session-menu-open:false;
        property <WindowDragRegion> ai-preview-region:{x:0,y:0,width:0,height:0};
        property <WindowDragRegion> ai-scroll-btn-region:{x:0,y:0,width:0,height:0};
        property <WindowDragRegion> ai-session-menu-region:{x:0,y:0,width:0,height:0};
        property <WindowDragRegion> desktop-menu-region:{x:0,y:0,width:0,height:0};
        in-out property <int> plugin-filter:0;in property <bool> plugin-loading:false;
        in property <string> plugin-status;in property <string> plugin-error;
        in property <[PluginCard]> plugin-items;
        in property <string> plugin-active-id;in property <string> plugin-active-title;in property <string> plugin-active-version;
        changed plugin-active-id=>{if root.plugin-active-id==""&&root.decl-video-fullscreen{root.decl-toggle-fullscreen(false);}root.page-entering=true;root.decl-sync();}
        callback plugin-refresh();callback plugin-import();callback plugin-upload-choice(int);callback plugin-filter-changed(int);
        callback plugin-action(string,string);callback plugin-close-active();callback plugin-state-changed();
        in property <bool> decl-requires-device:false;in property <bool> decl-layout-stack:false;in property <float> decl-primary-ratio:0.62;
        in-out property <bool> decl-video-fullscreen:false;
        out property <bool> decl-expanded:root.page==9&&root.plugin-active-id!=""&&root.decl-video-fullscreen;
        out property <bool> stage-expanded:root.desktop-expanded||root.decl-expanded;
        changed decl-expanded=>{root.bg-sync();root.material-controls();}
        in property <string> decl-error;in property <string> decl-header-status;in property <int> decl-header-phase:0;
        in property <image> decl-video-frame;in property <bool> decl-has-video-frame:false;
        in property <image> decl-arena-platform-image;in property <bool> decl-has-arena-platform-image:false;
        in property <[DeclBlock]> decl-primary-blocks;in property <[DeclBlock]> decl-secondary-blocks;
        callback decl-sync();callback decl-set-int(string,int);callback decl-set-float(string,float);callback decl-set-bool(string,bool);callback decl-set-string(string,string);
        callback decl-trigger-action(string,string,string);callback decl-pick-directory(string,string);callback decl-copy-text(string);
        callback decl-toggle-fullscreen(bool);
        callback decl-ssh-event(string,string,string);callback decl-core-event(string,string);
        in-out property <bool> terminal-open:false;
        changed terminal-open=>{if root.terminal-open&&root.page==10{root.ai-sidebar-open=false;}}
        out property <bool> terminal-visible:root.page!=0&&root.terminal-open&&!root.stage-expanded;
        in-out property <bool> terminal-loading:false;
        in-out property <bool> terminal-actions-open:false;
        changed terminal-visible=>{root.terminal-cancel-completion();if root.terminal-visible{if !root.material-solid{root.terminal-loading=true;}root.terminal-open-sync();}else{root.terminal-actions-open=false;root.terminal-loading=false;root.terminal-open-sync();if !root.stage-expanded{main-focus.focus();}}}
        in property <bool> material-active:false;
        in property <bool> inline-glass:false;changed inline-glass=>{AppColors.inline-glass=root.inline-glass;}
        in property <bool> nav-on-dark:false;
        in property <bool> header-on-dark:false;
        in property <bool> work-on-dark:false;changed work-on-dark=>{root.sync-adaptive-surface();}
        in property <bool> settings-on-dark:false;changed settings-on-dark=>{root.sync-adaptive-surface();}
        in property <bool> dialog-on-dark:false;changed dialog-on-dark=>{root.sync-adaptive-surface();}
        in property <bool> popup-on-dark:false;
        in property <bool> float-on-dark:false;
        in property <bool> scroll-btn-on-dark:false;
        in property <bool> session-menu-on-dark:false;
        in property <bool> terminal-float-on-dark:false;
        // Two-endpoint coupled jelly sliders (left nav rail + settings sidebar)
        in-out property <float> nav-bubble-cy:29.0;
        in-out property <float> nav-bubble-w:66.0;
        in-out property <float> nav-bubble-h:58.0;
        in-out property <float> nav-morph:0.0;
        in-out property <bool> nav-dragging:false;
        in-out property <int> nav-hover-index:-1;
        callback nav-pointer(int,float);
        callback nav-page-synced(int);
        in-out property <float> settings-bubble-cy:21.0;
        in-out property <float> settings-bubble-w:142.0;
        in-out property <float> settings-bubble-h:42.0;
        in-out property <float> settings-morph:0.0;
        in-out property <bool> settings-dragging:false;
        in-out property <int> settings-hover-index:-1;
        callback settings-pointer(int,float);
        callback settings-tab-synced(int);
        callback glass-opacity-changed();
        in property <bool> material-solid:false;
        in property <bool> high-contrast:false;changed high-contrast=>{AppColors.high-contrast=root.high-contrast;}
        in property <int> material-suggestion-target:1;
        in property <string> material-status;
        callback material-refresh();callback material-controls();callback material-response(bool);
        changed material-solid=>{AppColors.motion=!root.material-solid&&!root.native-hidden;root.bg-sync();}
        in property <image> material-dialog;
        out property <bool> material-settings-visible:root.settings-preparing||root.settings-open;
        out property <MaterialRect> material-settings-rect:{x:settings-panel.x/1px,y:settings-panel.y/1px,width:settings-panel.width/1px,height:settings-panel.height/1px,radius:24};
        out property <MaterialRect> material-dialog-rect:{x:modal-panel.x/1px,y:modal-panel.y/1px,width:modal-panel.width/1px,height:modal-panel.height/1px,radius:24};
        out property <MaterialRect> material-extra-modal-rect:root.quick-open?{x:quick-panel.x/1px,y:quick-panel.y/1px,width:quick-panel.width/1px,height:quick-panel.height/1px,radius:24}:root.ai-config-visible?{x:ai-config-panel.x/1px,y:ai-config-panel.y/1px,width:ai-config-panel.width/1px,height:ai-config-panel.height/1px,radius:24}:root.ai-diff-visible?{x:ai-diff-panel.x/1px,y:ai-diff-panel.y/1px,width:ai-diff-panel.width/1px,height:ai-diff-panel.height/1px,radius:24}:root.ai-high-risk-visible?{x:ai-high-risk-panel.x/1px,y:ai-high-risk-panel.y/1px,width:ai-high-risk-panel.width/1px,height:ai-high-risk-panel.height/1px,radius:24}:root.ai-switch-model-visible?{x:ai-switch-panel.x/1px,y:ai-switch-panel.y/1px,width:ai-switch-panel.width/1px,height:ai-switch-panel.height/1px,radius:24}:root.ai-delete-visible?{x:ai-delete-panel.x/1px,y:ai-delete-panel.y/1px,width:ai-delete-panel.width/1px,height:ai-delete-panel.height/1px,radius:24}:root.ai-rename-visible?{x:ai-rename-panel.x/1px,y:ai-rename-panel.y/1px,width:ai-rename-panel.width/1px,height:ai-rename-panel.height/1px,radius:24}:root.terminal-rename-visible?{x:terminal-rename-panel.x/1px,y:terminal-rename-panel.y/1px,width:terminal-rename-panel.width/1px,height:terminal-rename-panel.height/1px,radius:24}:{x:0,y:0,width:0,height:0,radius:24};
        out property <MaterialRect> material-popup-rect:ContextMenu.opened?{x:context-menu-host.menu-x/1px,y:context-menu-host.menu-y/1px,width:context-menu-host.menu-width/1px,height:context-menu-host.menu-height/1px,radius:13}:SelectPopup.opened?{x:select-host.menu-x/1px,y:select-host.menu-top/1px,width:select-host.menu-width/1px,height:max(36px,select-host.revealed-height)/1px,radius:13}:(ToolHint.text!=""&&!root.native-hidden)?{x:tool-hint-host.hint-x/1px,y:tool-hint-host.hint-y/1px,width:tool-hint-host.hint-width/1px,height:tool-hint-host.hint-height/1px,radius:10}:{x:0,y:0,width:0,height:0,radius:13};
        out property <MaterialRect> material-work-float-rect:(root.page==10&&root.ai-preview-region.width>16&&root.ai-preview-region.height>16)?{x:root.ai-preview-region.x,y:root.ai-preview-region.y,width:root.ai-preview-region.width,height:root.ai-preview-region.height,radius:14}:(root.page==5&&root.desktop-tools-open&&root.desktop-menu-region.width>16&&root.desktop-menu-region.height>16)?{x:root.desktop-menu-region.x,y:root.desktop-menu-region.y,width:root.desktop-menu-region.width,height:root.desktop-menu-region.height,radius:13}:{x:0,y:0,width:0,height:0,radius:14};
        out property <MaterialRect> material-scroll-btn-rect:(root.page==10&&root.ai-scroll-btn-region.width>16&&root.ai-scroll-btn-region.height>16)?{x:root.ai-scroll-btn-region.x,y:root.ai-scroll-btn-region.y,width:root.ai-scroll-btn-region.width,height:root.ai-scroll-btn-region.height,radius:17}:{x:0,y:0,width:0,height:0,radius:17};
        out property <MaterialRect> material-session-menu-rect:(root.page==10&&root.ai-session-menu-open&&root.ai-session-menu-region.width>16&&root.ai-session-menu-region.height>16)?{x:root.ai-session-menu-region.x,y:root.ai-session-menu-region.y,width:root.ai-session-menu-region.width,height:root.ai-session-menu-region.height,radius:13}:{x:0,y:0,width:0,height:0,radius:13};
        out property <MaterialRect> material-terminal-float-rect:(root.terminal-visible&&terminal-view.float-width>16px&&terminal-view.float-height>16px)?{x:terminal-view.float-x/1px,y:terminal-view.float-y/1px,width:terminal-view.float-width/1px,height:terminal-view.float-height/1px,radius:13}:{x:0,y:0,width:0,height:0,radius:13};
        in property <image> material-nav;in property <image> material-header;in property <image> material-terminal;in property <image> material-work;
        out property <color> material-tint:Palette.background;
        out property <MaterialRect> material-nav-rect:{x:nav-panel.x/1px,y:nav-panel.y/1px,width:nav-panel.width/1px,height:nav-panel.height/1px,radius:nav-panel.border-radius/1px};
        out property <MaterialRect> material-header-rect:root.stage-expanded?{x:(work-area.x+work-layout.padding-left)/1px,y:(work-area.y+work-layout.padding-top)/1px,width:(work-area.width - work-layout.padding-left - work-layout.padding-right)/1px,height:46,radius:14}:{x:header-panel.x/1px,y:header-panel.y/1px,width:header-panel.width/1px,height:header-panel.height/1px,radius:header-panel.border-radius/1px};
        out property <MaterialRect> desktop-work-rect:{x:work-area.x/1px,y:work-area.y/1px,width:work-area.width/1px,height:work-area.height/1px,radius:work-area.border-radius/1px};
        out property <MaterialRect> material-terminal-rect:{x:terminal-panel.x/1px,y:terminal-panel.y/1px,width:terminal-panel.width/1px,height:terminal-panel.height/1px,radius:terminal-panel.border-radius/1px};
        out property <ChromeLayout> chrome-layout:{nav:nav-pill.y/1px,drawer:root.drawer-space/1px,drawer-x:terminal-panel.x/1px,settings-y:settings-panel.y/1px,settings-opacity:root.settings-progress,settings-tab:settings-pill.y/1px,page:root.page-phase,dialog-y:modal-panel.y/1px,dialog-opacity:root.dialog-phase,advanced:root.observed-advanced,connection-height:root.observed-connection,busy-phase:root.observed-busy-phase,busy-wave:root.observed-busy-wave,busy:root.observed-busy?1:0,select-phase:select-host.phase,select-y:select-host.menu-top/1px,select-height:select-host.revealed-height/1px};
        property <int> nav-index:root.page==5?1:root.page==6?2:root.page==3?3:root.page==8?4:root.page==10?5:root.page==9?6:0;
        property <length> drawer-preferred:-1px;
        property <bool> drawer-resizing:false;
        property <length> drawer-maximum:max(320px,root.width - 692px);
        property <length> drawer-width:min(root.drawer-maximum,max(320px,root.drawer-preferred<0px?min(580px,max(360px,(root.width - 132px)*0.4)):root.drawer-preferred));
        property <length> drawer-space:root.page!=0&&root.terminal-open?root.drawer-width+14px:0px;
        property <length> work-area-target-width:root.stage-expanded?root.width - 24px:root.width - (root.native-macos?119px:132px) - (root.terminal-visible?root.drawer-width+14px:0px);
        property <bool> compact-content:root.work-area-target-width<860px;
        animate drawer-space {duration:AppColors.motion&&!root.drawer-resizing?320ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        in property <image> bg-frame;in property <bool> bg-has-frame;in property <bool> bg-custom;in property <color> bg-color:#eaf0f8;
        in property <int> bg-width;in property <int> bg-height;in property <bool> bg-busy;in property <bool> bg-cancellable;
        in-out property <string> bg-hex:"#eaf0f8";in-out property <float> bg-volume:0;in-out property <float> bg-material:100;changed bg-material=>{AppColors.glass-opacity=clamp(root.bg-material,0,100)/100.0;root.glass-opacity-changed();}
        in-out property <int> glass-quality:2;changed glass-quality=>{root.material-controls();}in-out property <bool> adaptive-text:true;changed adaptive-text=>{root.material-controls();}in property <bool> glass-loaded:false;in property <string> glass-error;callback glass-controls(bool);
        in property <string> bg-status;in property <string> bg-error;
        in property <float> bg-saved-crop-x;in property <float> bg-saved-crop-y;in property <float> bg-saved-crop-width:1;in property <float> bg-saved-crop-height:1;
        in property <image> bg-preview;in property <int> bg-preview-width:1;in property <int> bg-preview-height:1;
        in property <float> bg-crop-x;in property <float> bg-crop-y;in property <float> bg-crop-width:1;in property <float> bg-crop-height:1;
        in property <bool> bg-color-preview:false;
        property <bool> bg-crop-preview:root.dialog-kind==8;
        // Inline FemtoVG GPU Liquid Glass captures live VRAM framebuffer directly, so it works
        // seamlessly even on solid colors, default gradient, AND live color/crop previews!
        property <bool> bg-draft-preview:root.bg-color-preview||root.bg-crop-preview;
        property <bool> use-material-frame:root.material-active&&(root.inline-glass||!root.bg-draft-preview);
        callback bg-sync();callback bg-window-resized();callback bg-action(string);callback bg-controls();callback bg-progress(string,string,string);callback bg-ready(string,string);
        changed width=>{root.bg-window-resized();}
        changed height=>{root.bg-window-resized();}
        callback bg-crop-response(bool);callback bg-crop-reset();callback bg-crop-gesture(int,float,float);callback bg-crop-arrow(float,float,bool);
        changed bg-busy=>{root.bg-sync();}
        in property <image> desktop-frame;
        in property <int> desktop-source-width;
        in property <int> desktop-source-height;
        in property <image> desktop-cursor;
        in property <bool> desktop-cursor-known;
        in property <int> desktop-cursor-width;
        in property <int> desktop-cursor-height;
        in property <int> desktop-cursor-hot-x;
        in property <int> desktop-cursor-hot-y;
        in property <bool> desktop-ready:false;
        in property <bool> desktop-expanded:false;
        callback desktop-expand(bool);
        in-out property <bool> desktop-tools-open:false;
        changed desktop-expanded=>{root.bg-sync();root.material-controls();}
        in property <bool> desktop-active:false;
        in property <bool> desktop-wanted:false;
        in property <bool> desktop-clipboard-available:false;
        in-out property <bool> desktop-readonly:false;
        in-out property <bool> desktop-fit:true;
        in property <string> desktop-status;
        in property <string> desktop-error;
        in-out property <int> desktop-focus-revision;
        callback desktop-view-changed();callback desktop-quality-changed();callback desktop-action(string);callback desktop-readonly-changed();
        callback desktop-pointer(float,float,float,float,int,bool);callback desktop-motion(float,float,float,float);callback desktop-wheel(float,float,float,float,int,int);
        callback desktop-key(string,bool,bool,bool)->bool;callback desktop-text(string);callback desktop-focused(bool);
        callback desktop-notice(string,string,string,string,bool);callback desktop-finished(string,string);callback desktop-drawn(string);callback desktop-environment(string);
        changed connected=>{if root.connected{root.connection-details-open=true;if root.quick-candidate{root.quick-finished();}}else{root.terminal-rename-key="";root.terminal-rename-name="";root.terminal-rename-default="";root.terminal-rename-had-custom=false;}root.desktop-view-changed();}
        changed english=>{AppColors.english=root.english;root.monitor-sync();root.ai-sync();root.decl-sync();root.files-sync();root.desktop-view-changed();root.plugin-state-changed();root.terminal-reload();}
        in property <[TerminalTab]> terminal-tabs;
        in property <[TerminalCell]> terminal-cells;
        in property <string> terminal-active;
        in property <int> terminal-active-index:-1;
        in property <string> terminal-phase;
        in property <string> terminal-status;in property <string> terminal-information;
        in property <string> terminal-error;
        in property <string> terminal-log-status;
        in property <bool> terminal-log-error;
        in property <bool> terminal-busy:false;
        in property <bool> terminal-sending:false;
        in property <int> terminal-cursor-column;
        in property <int> terminal-cursor-row;
        in property <bool> terminal-cursor-visible;
        in-out property <string> terminal-draft;
        in-out property <string> terminal-project;
        in property <[CompletionRow]> terminal-completions;
        in property <int> terminal-completion-index;
        in property <bool> terminal-completion-loading;
        in property <bool> terminal-completion-truncated;
        in property <int> terminal-command-caret;
        in property <int> terminal-command-revision;
        out property <bool> terminal-completion-active:root.terminal-completion-loading||root.terminal-completions.length>0;
        callback terminal-reload();callback terminal-open-sync();callback terminal-flush();callback terminal-failure(string,string,string);callback terminal-sent(string,string,string);
        callback terminal-close-tab(string);callback terminal-select(string);callback terminal-rename-tab(string,string);callback terminal-action(string);callback terminal-copy();callback terminal-paste();
        callback terminal-scroll(int);callback terminal-selection(int,int,int,int);callback terminal-resize(int,int);
        callback terminal-committed(string);callback terminal-key(string,bool,bool,bool)->bool;
        callback terminal-draft-edited(string,int);callback terminal-project-edited(string);callback terminal-send-command();
        callback terminal-editor-key(string,bool,bool,bool,bool)->bool;callback terminal-editor-focused(bool);
        callback terminal-choose-completion(int);callback terminal-cancel-completion();
        callback terminal-completion-result(string,string,string,string,string);
        callback terminal-guard-result(int,bool,string,string,string);
        in property <[LogRow]> log-rows;
        in property <[string]> log-projects;
        in property <[string]> log-days;
        in-out property <int> log-origin-index:0;
        in-out property <int> log-project-index:0;
        in-out property <int> log-day-index:0;
        in-out property <int> log-status-index:0;
        in property <bool> logs-loading:false;
        in property <bool> logs-mutating:false;
        in property <bool> logs-selectable:false;
        in-out property <bool> logs-all-checked:false;
        in property <int> logs-checked:0;
        in property <bool> logs-back:false;
        in property <bool> logs-next:false;
        in property <string> logs-summary;
        in property <string> logs-notice;
        in property <string> logs-message;
        in property <string> logs-error;
        in property <string> log-directory;
        in property <bool> log-selected:false;
        in property <bool> log-reading:false;
        in property <bool> log-live:false;
        in property <string> log-command;
        in property <string> log-metadata;
        in property <[LogFact]> log-left-facts;in property <[LogFact]> log-right-facts;in property <string> log-file;
        in property <string> log-warning;
        in property <string> log-output;
        property <bool> can-browse:!root.logs-loading&&!root.logs-mutating&&root.main-can-interact;
        callback refresh-logs();callback poll-logs();callback filter-logs(int,int,int,int);callback log-page(bool);
        callback select-log(string);callback toggle-log(string,bool);callback select-all-logs(bool);callback remove-logs();
        callback choose-log-directory();callback open-log-directory(bool);callback fullscreen();callback set-theme(int);
        changed theme=>{AppColors.preferred-accent=root.theme==1?#2b8169:root.theme==2?#53657f:#356ce5;}
        changed page=>{SelectPopup.opened=false;ContextMenu.opened=false;root.page-entering=true;root.nav-page-synced(root.nav-index);if root.page!=5{root.desktop-tools-open=false;root.desktop-menu-region={x:0,y:0,width:0,height:0};root.desktop-expand(false);}if root.page!=10{root.ai-session-menu-open=false;root.ai-preview-region={x:0,y:0,width:0,height:0};root.ai-scroll-btn-region={x:0,y:0,width:0,height:0};root.ai-session-menu-region={x:0,y:0,width:0,height:0};}root.bg-sync();root.monitor-sync();root.decl-sync();root.files-sync();root.desktop-view-changed();root.terminal-cancel-completion();if root.page==3{root.refresh-logs();}if root.page==10{root.ai-sync();}if root.page==9&&root.plugin-active-id==""&&root.plugin-filter==1{root.plugin-refresh();}if root.terminal-visible{root.terminal-reload();}}
        changed native-hidden=>{AppColors.motion=!root.material-solid&&!root.native-hidden;root.bg-sync();root.monitor-sync();root.decl-sync();root.files-sync();root.desktop-view-changed();if root.native-hidden{root.terminal-cancel-completion();}if !root.native-hidden&&root.page==3{root.refresh-logs();}if !root.native-hidden&&root.terminal-visible{root.terminal-reload();}}
        Timer {interval:1200ms;running:root.page==3&&root.log-live&&!root.native-hidden&&root.can-interact;triggered=>{root.poll-logs();}}

        in-out property <int> environment-source:0;
        in-out property <int> desktop-mode:0;
        changed desktop-mode=>{root.desktop-quality-changed();}
        in-out property <string> log-limit:"1024";
        in-out property <int> dialog-kind:0;in-out property <int> painted-dialog:0;
        property <float> dialog-phase:root.dialog-kind!=0?1:0;
        animate dialog-phase {duration:AppColors.motion&&root.dialog-kind!=0?160ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
        property <int> color-focus-ticket;property <length> color-anchor-x;property <length> color-anchor-y;
        property <bool> can-interact:root.painted-dialog==0&&!root.quick-open&&!root.system-busy&&!root.migration-busy;
        property <bool> main-can-interact:root.can-interact&&!root.secondary-overlay-open;
        in property <bool> migration-busy:false;in property <bool> migration-executing:false;
        in property <string> migration-status;in property <string> migration-error;
        callback migration-action(bool);callback migration-confirm(string,string,string,bool);callback migration-finished(string,string,string);
        in property <string> dialog-title;
        in property <string> dialog-message;
        property <bool> accept-focused:confirm-response.focused;
        property <bool> can-edit:!root.busy && !root.connected && !root.logs-mutating && root.main-can-interact;
        callback select-device(string);callback select-found(string);callback new-device();
        callback save-device();callback connect-device();callback disconnect-device();callback remove-device();
        in-out property <string> program-path;in-out property <string> program-directory;
        in-out property <int> program-mode:0;in-out property <bool> program-sudo:false;in property <string> program-error;
        callback terminal-program-open();callback terminal-program-run();callback terminal-program-response(bool);
        callback choose-key();callback discover();callback cancel-discovery();callback respond(bool);callback dialog-closed();
        callback set-language(int);callback set-appearance(int);callback set-environment(int);callback set-desktop-mode(int);callback save-log-limit(string);
        changed appearance=>{Palette.color-scheme=root.appearance==0?ColorScheme.light:root.appearance==1?ColorScheme.dark:ColorScheme.unknown;}
        changed dialog-kind=>{
            if root.dialog-kind!=0 {
                SelectPopup.opened=false;
                ContextMenu.opened=false;
                root.painted-dialog=root.dialog-kind;
                root.bg-sync();
                if root.dialog-kind==14{picker-view.focus-selection();}
                else if root.dialog-kind==8{crop-view.focus-selection();}
                else if root.dialog-kind==15{folder-name.focus();}
                else {cancel-response.focus();}
            } else {
                let previous=root.painted-dialog;
                root.painted-dialog=0;
                root.bg-sync();
                if root.quick-open{quick-view.focus-first();}
                else if root.settings-open{
                    if previous==14{root.color-focus-ticket+=1;}
                    else if root.settings-section==1{settings-storage.focus();}
                    else if root.settings-section==2{settings-skills.focus();}
                    else if root.settings-section==3{settings-about.focus();}
                    else{settings-general.focus();}
                } else {main-focus.focus();}
                root.dialog-closed();
            }
        }
        // The cache hint lowers this group to the renderer's first Layer.
        Rectangle {
        width:root.width;height:root.height;cache-rendering-hint:root.blur-workbench;
        Rectangle {
            opacity:root.native-material&&!root.bg-draft-preview?0.12:1;
            background:root.bg-color-preview?root.bg-picker-color:root.bg-custom?root.bg-color:AppColors.dark?#121418:@linear-gradient(135deg,#edf3fa,#f4f5fa 58%,#e9eff8);
            if root.bg-crop-preview:Image {
                property <int> cx: clamp(round(root.bg-crop-x*root.bg-preview-width), 0, max(0, root.bg-preview-width - 1));
                property <int> cy: clamp(round(root.bg-crop-y*root.bg-preview-height), 0, max(0, root.bg-preview-height - 1));
                source:root.bg-preview;width:parent.width;height:parent.height;image-fit:cover;
                source-clip-x:self.cx;
                source-clip-y:self.cy;
                source-clip-width:clamp(round(root.bg-crop-width*root.bg-preview-width), 1, max(1, root.bg-preview-width - self.cx));
                source-clip-height:clamp(round(root.bg-crop-height*root.bg-preview-height), 1, max(1, root.bg-preview-height - self.cy));
            }
            if root.bg-has-frame&&!root.bg-draft-preview:Image {
                property <int> cx: clamp(round(root.bg-saved-crop-x*root.bg-width), 0, max(0, root.bg-width - 1));
                property <int> cy: clamp(round(root.bg-saved-crop-y*root.bg-height), 0, max(0, root.bg-height - 1));
                source:root.bg-frame;width:parent.width;height:parent.height;image-fit:cover;
                source-clip-x:self.cx;
                source-clip-y:self.cy;
                source-clip-width:clamp(round(root.bg-saved-crop-width*root.bg-width), 1, max(1, root.bg-width - self.cx));
                source-clip-height:clamp(round(root.bg-saved-crop-height*root.bg-height), 1, max(1, root.bg-height - self.cy));
            }
        }
        if root.material-solid:Rectangle {background:Palette.background;}
        // THESIS: A clear work area between the familiar left rail and optional shared terminal.
        // OWN-WORLD: User-pinned Liquid Glass; bounded background-only GPU surfaces and native controls.
        // STORY: Select a workspace, work in place, open the same terminal without leaving that page.
        // FORM: Code-led extension of the approved PortCanvas desktop structure; no new identity choice.
        // FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, and DESIGN.md
        main-focus:=FocusScope {enabled:!root.secondary-overlay-open&&!root.system-busy&&!root.migration-busy;
            key-pressed(event)=>{if event.text==Key.Tab{AppColors.keyboard-focus=true;return reject;}if ContextMenu.handle-key(event.text){return accept;}return reject;}
            nav-panel:=MaterialPanel {visible:!root.stage-expanded;x:root.native-macos?6px:16px;y:root.native-macos?5px:root.body-top;width:root.native-macos?85px:84px;height:root.native-macos?parent.height - 21px:parent.height - root.body-top - 16px;border-radius:root.native-macos?16px:24px;glass-slot:0;surface-dark:root.inline-glass?root.nav-on-dark:AppColors.dark;material:root.material-nav;active:root.use-material-frame;strength:root.bg-material;solid:root.material-solid;
                VerticalBox {padding-left:9px;padding-right:9px;padding-top:root.native-macos&&!root.window-is-fullscreen?0px:8px;padding-bottom:8px;spacing:root.native-macos&&!root.window-is-fullscreen?0px:4px;
                    if root.native-macos&&!root.window-is-fullscreen:Rectangle {height:50px;vertical-stretch:0;background:transparent;
                        Rectangle {x:3px;y:40px;width:parent.width - 6px;height:1px;background:AppColors.edge;}
                    }
                    Rectangle {height:442px;vertical-stretch:0;background:transparent;
                        property <int> active-visual-idx:root.nav-hover-index>=0?root.nav-hover-index:root.nav-index;
                        // Borderless resting selection pill sharing exact shrinking bounds with Slot 4!
                        // Keeps `nav-pill.y` exact (0..384px) for chrome-layout telemetry & 0.0px centering.
                        nav-pill:=Rectangle {
                            property <length> pw:root.inline-glass?(root.nav-bubble-w * 1px):parent.width;
                            property <length> ph:root.inline-glass?(root.nav-bubble-h * 1px):58px;
                            x:(parent.width - pw)/2;
                            y:root.inline-glass?(root.nav-bubble-cy * 1px - ph/2):(root.nav-index*64px);
                            width:pw;height:ph;
                            border-radius:root.inline-glass?(16px + root.nav-morph * 14px):16px;
                            background:root.inline-glass?(AppColors.dark?(root.nav-on-dark?rgba(255,255,255,0.09 + 0.05 * AppColors.eff-op):rgba(15,23,42,0.14 + 0.14 * AppColors.eff-op)):(root.nav-on-dark?rgba(255,255,255,0.10 + 0.05 * AppColors.eff-op):rgba(255,255,255,0.62 + 0.28 * AppColors.eff-op))):AppColors.soft;
                            opacity:root.inline-glass&&!root.material-solid?clamp(1.0 - root.nav-morph,0.0,1.0):1.0;
                            animate y {duration:!root.inline-glass&&AppColors.motion?220ms:0ms;easing:cubic-bezier(0.22,0.61,0.36,1);}
                        }
                        // Single unified icon+label layer ALWAYS behind Slot 4 crystal bubble (zero double-vision!)
                        VerticalBox {padding:0px;spacing:6px;
                            nav-devices:=NavButton {text:root.english?"Devices":"设备";icon:@image-url("icons/devices.svg");shared-selection:true;surface-dark:root.inline-glass?root.nav-on-dark:AppColors.dark;selected:active-visual-idx==0;enabled:root.main-can-interact;clicked=>{root.page=0;}}
                            nav-desktop:=NavButton {text:root.english?"Desktop":"桌面";icon:@image-url("icons/desktop.svg");shared-selection:true;surface-dark:root.inline-glass?root.nav-on-dark:AppColors.dark;selected:active-visual-idx==1;enabled:root.main-can-interact;clicked=>{root.page=5;}}
                            nav-files:=NavButton {text:root.english?"Files":"文件";icon:@image-url("icons/files.svg");shared-selection:true;surface-dark:root.inline-glass?root.nav-on-dark:AppColors.dark;selected:active-visual-idx==2;enabled:root.main-can-interact;clicked=>{root.page=6;}}
                            nav-logs:=NavButton {text:root.english?"Logs":"日志";icon:@image-url("icons/logs.svg");shared-selection:true;surface-dark:root.inline-glass?root.nav-on-dark:AppColors.dark;selected:active-visual-idx==3;enabled:root.main-can-interact;clicked=>{root.page=3;}}
                            nav-monitor:=NavButton {text:root.english?"Monitor":"性能";icon:@image-url("icons/monitor.svg");shared-selection:true;surface-dark:root.inline-glass?root.nav-on-dark:AppColors.dark;selected:active-visual-idx==4;enabled:root.main-can-interact;clicked=>{root.page=8;}}
                            nav-ai:=NavButton {text:root.english?"Assistant":"助手";icon:@image-url("icons/ai.svg");shared-selection:true;surface-dark:root.inline-glass?root.nav-on-dark:AppColors.dark;selected:active-visual-idx==5;enabled:root.main-can-interact;clicked=>{root.page=10;}}
                            nav-plugins:=NavButton {text:root.english?"Plugins":"插件";icon:@image-url("icons/plugins.svg");shared-selection:true;surface-dark:root.inline-glass?root.nav-on-dark:AppColors.dark;selected:active-visual-idx==6;enabled:root.main-can-interact;clicked=>{root.page=9;}}
                        }
                        // Slot 4: Active vertical jelly crystal bubble (refracts intact nav-panel glass + icons!)
                        if root.inline-glass&&!root.material-solid&&root.nav-morph>0.005:Rectangle {
                            property <length> pw:root.nav-bubble-w * 1px;
                            property <length> ph:root.nav-bubble-h * 1px;
                            x:(parent.width - pw)/2;
                            y:root.nav-bubble-cy * 1px - ph/2;
                            width:pw;height:ph;
                            opacity:root.nav-morph;
                            background:root.nav-on-dark?#070dc401:#070d4401;
                        }
                        // Unified press-hold glide + vertical drag + commit-on-release TouchArea!
                        TouchArea {
                            x:0px;y:0px;width:parent.width;height:parent.height;
                            enabled:root.main-can-interact;
                            mouse-cursor:MouseCursor.pointer;
                            pointer-event(ev)=>{
                                if ev.button==PointerEventButton.left{
                                    let ly=self.mouse-y/1px;
                                    if ev.kind==PointerEventKind.down{
                                        root.nav-pointer(0,ly);
                                    } else if ev.kind==PointerEventKind.up||ev.kind==PointerEventKind.cancel{
                                        root.nav-pointer(2,ly);
                                    }
                                }
                            }
                            moved=>{if self.pressed{root.nav-pointer(1,self.mouse-y/1px);}}
                        }
                    }
                    Rectangle {min-height:0px;vertical-stretch:1;background:transparent;}
                    settings-entry:=NavButton {text:root.english?"Settings":"设置";icon:@image-url("icons/settings.svg");surface-dark:root.inline-glass?root.nav-on-dark:AppColors.dark;selected:false;enabled:root.main-can-interact;clicked=>{root.settings-open=true;}}
                }
            }
            header-panel:=MaterialPanel {visible:!root.stage-expanded;x:root.native-macos?103px:16px;y:root.native-macos?5px:12px;width:parent.width - (root.native-macos?119px:32px);height:root.native-macos?41px:46px;border-radius:root.native-macos?14px:16px;glass-slot:0;surface-dark:root.inline-glass?root.header-on-dark:AppColors.dark;material:root.material-header;active:root.use-material-frame;strength:root.bg-material;solid:root.material-solid;
                HorizontalBox {padding-left:14px;padding-right:root.custom-caption?8px:10px;padding-top:0px;padding-bottom:0px;spacing:10px;
                    header-brand:=Rectangle {width:root.native-macos?164px:174px;horizontal-stretch:0;background:transparent;
                        Image {x:0px;y:(parent.height - self.height)/2;source:@image-url("../assets/portcanvas.png");image-fit:contain;width:root.native-macos?26px:28px;height:root.native-macos?26px:28px;}
                        Image {x:root.native-macos?34px:36px;y:(parent.height - self.height)/2;source:@image-url("../assets/wordmark.svg");image-fit:contain;width:root.native-macos?130px:138px;height:root.native-macos?28px:30px;}
                    }
                    if root.update-phase=="available":Rectangle {width:update-button.preferred-width;horizontal-stretch:0;background:transparent;
                        update-button:=ActionButton {y:(parent.height - self.height)/2;height:root.native-macos?28px:30px;icon:@image-url("icons/download.svg");has-icon:true;text:root.tr("发现新版本",root.english)+" v"+root.update-version;enabled:root.main-can-interact;clicked=>{root.settings-section=3;root.settings-open=true;}}
                    }
                    header-drag:=Rectangle {background:transparent;horizontal-stretch:1;}
                    if root.page!=0:Rectangle {width:96px;horizontal-stretch:0;background:transparent;
                        ActionButton {y:(parent.height - self.height)/2;height:root.native-macos?28px:30px;text:root.english?"Terminal":"终端";icon:@image-url("icons/terminal.svg");has-icon:true;primary:root.terminal-open;width:parent.width;enabled:root.main-can-interact;accessible-checkable:true;accessible-checked:root.terminal-open;clicked=>{root.terminal-open=!root.terminal-open;}}
                    }
                    Rectangle {width:header-status.preferred-width;horizontal-stretch:0;background:transparent;
                        header-status:=ConnectionBadge {y:(parent.height - self.height)/2;surface-dark:root.inline-glass?root.header-on-dark:AppColors.dark;text:root.tr(root.connection-status,root.english);phase:root.connected?2:root.busy?1:root.error!=""?3:0;}
                    }
                    if root.custom-caption&&!root.native-macos:WindowControls {
                        english:root.english;restore:root.window-is-maximized||root.window-is-fullscreen;
                        surface-dark:root.inline-glass?root.header-on-dark:AppColors.dark;
                        minimize=>{root.window-minimize();}
                        toggle-maximize=>{root.window-toggle-maximize();}
                        close=>{root.window-close();}
                    }
                }
            }
            work-area:=MaterialPanel {surface-dark:root.inline-glass?root.work-on-dark:AppColors.dark;material:root.material-work;active:root.use-material-frame&&!root.stage-expanded;strength:root.bg-material;solid:root.material-solid;x:root.native-macos?103px:116px;y:root.body-top;width:parent.width - (root.native-macos?119px:132px) - root.drawer-space;height:parent.height - root.body-top - 16px;
                flat:root.stage-expanded;border-radius:24px;
                states [expanded when root.stage-expanded:{
                    x:12px;y:root.native-macos?6px:12px;width:parent.width - 24px;height:parent.height - (root.native-macos?18px:24px);border-radius:14px;
                    work-layout.padding-left:0px;work-layout.padding-right:0px;work-layout.padding-top:0px;work-layout.padding-bottom:0px;
                    in {animate x,y,width,height,border-radius {duration:root.material-solid?0ms:240ms;easing:ease-out;}animate work-layout.padding-left,work-layout.padding-right,work-layout.padding-top,work-layout.padding-bottom {duration:root.material-solid?0ms:240ms;easing:ease-out;}}
                    out {animate x,y,width,height,border-radius {duration:root.material-solid?0ms:240ms;easing:ease-out;}animate work-layout.padding-left,work-layout.padding-right,work-layout.padding-top,work-layout.padding-bottom {duration:root.material-solid?0ms:240ms;easing:ease-out;}}
                }]
                work-layout:=VerticalBox {y:(1-root.page-phase)*5px;padding-left:root.compact-content?18px:root.width<1120px?22px:30px;padding-right:root.compact-content?18px:root.width<1120px?22px:30px;padding-top:root.page==10?18px:26px;padding-bottom:root.page==10?20px:24px;spacing:root.page==10?10px:20px;
            if !root.stage-expanded&&root.system-error!="":Text {text:root.tr(root.system-error,root.english);color:AppColors.danger;wrap:word-wrap;vertical-stretch:0;}
            if !root.stage-expanded&&root.page!=1&&root.bg-error!="":Text {text:root.tr(root.bg-error,root.english);color:AppColors.danger;wrap:word-wrap;vertical-stretch:0;}
            if !root.stage-expanded&&root.migration-error!="":Text {text:root.tr(root.migration-error,root.english);color:AppColors.danger;wrap:word-wrap;vertical-stretch:0;}
            // DEVICE PATH: flat selectable list, scrollable credentials, always-reachable actions.
            // Preserve the existing profile, trust, cancellation and migration callbacks.
            if !root.stage-expanded&&root.page==9&&root.plugin-active-id!="":HorizontalBox {padding:0px;spacing:10px;vertical-stretch:0;height:42px;
                VerticalLayout {alignment:center;horizontal-stretch:0;DesktopTool {surfaced:true;height:34px;text:root.tr("返回插件",root.english);icon:@image-url("icons/chevron-right.svg");icon-angle:180deg;enabled:root.main-can-interact;clicked=>{root.plugin-close-active();}}}
                Text {text:root.plugin-active-title;font-size:22px;font-weight:AppColors.bold-weight;color:AppColors.ink;vertical-alignment:center;}
                if root.plugin-active-version!="":VerticalLayout {alignment:center;horizontal-stretch:0;Rectangle {property <length> pad-x:CapsuleMetrics.pad-pure-text(24px);preferred-width:active-ver.preferred-width + self.pad-x * 2;height:24px;border-radius:12px;background:AppColors.soft;
                    active-ver:=Text {x:parent.pad-x;y:CapsuleMetrics.text-y-nudge;width:max(0px,parent.width - parent.pad-x * 2);height:parent.height;text:"v"+root.plugin-active-version;font-size:11px;color:AppColors.muted;horizontal-alignment:center;vertical-alignment:center;}
                }}
                Rectangle {background:transparent;horizontal-stretch:1;}
                if root.decl-header-status!="":VerticalLayout {alignment:center;horizontal-stretch:0;ConnectionBadge {text:root.tr(root.decl-header-status,root.english);phase:root.decl-header-phase;}}
            }
            if !root.stage-expanded&&!(root.page==9&&root.plugin-active-id!=""):HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;height:(root.page==5||(root.page==8&&root.connected&&root.monitor-host-summary!=""))?60px:root.page==10?38px:42px;
                VerticalBox {padding:0px;spacing:4px;vertical-stretch:0;alignment:center;
                    Text {text:root.tr(root.page==0?"设备连接与管理":root.page==5?"远程桌面":root.page==6?"文件管理与传输":root.page==3?"本地运行日志":root.page==8?"设备性能":root.page==10?"助手":"插件",root.english);font-size:25px;font-weight:AppColors.bold-weight;color:AppColors.ink;vertical-stretch:0;}
                    if root.page==5:Text {text:(root.connected-device-name!=""?root.connected-device-name:root.device-name)+" · "+root.display;font-size:11px;color:AppColors.muted;vertical-stretch:0;}
                    if root.page==8&&root.connected&&root.monitor-host-summary!="":Text {text:(root.connected-device-name!=""?root.connected-device-name:root.device-name)+" · "+root.monitor-host-summary;font-size:11px;color:AppColors.muted;vertical-stretch:0;}
                }
                if root.page==10&&root.ai-configured:VerticalLayout {alignment:center;horizontal-stretch:0;padding-left:6px;
                    DesktopTool {surfaced:true;height:30px;show-text:!root.terminal-visible||root.width>=1180px;label:root.tr(root.ai-sidebar-open?"收起侧栏":"会话栏",root.english);text:root.tr(root.ai-sidebar-open?"收起侧栏":"会话栏",root.english);icon:@image-url("icons/sidebar.svg");checked:root.ai-sidebar-open;enabled:root.main-can-interact;clicked=>{root.ai-sidebar-open=!root.ai-sidebar-open;}}
                }
                Rectangle {background:transparent;horizontal-stretch:1;}
                if root.page==5:HorizontalBox {padding:0px;spacing:8px;
                    VerticalLayout {alignment:center;horizontal-stretch:0;ActionButton {text:root.tr(root.desktop-active&&!root.desktop-ready?"取消连接":root.desktop-ready?"重新连接桌面":"连接桌面",root.english);icon:@image-url("icons/connect.svg");has-icon:true;primary:true;enabled:root.main-can-interact;clicked=>{if root.desktop-active&&!root.desktop-ready{root.desktop-action("stop");}else{if root.desktop-ready{root.desktop-action("stop");}root.desktop-action("start");}}}}
                }
                if root.page==3:VerticalLayout {alignment:center;horizontal-stretch:0;ActionButton {text:root.tr("刷新",root.english);icon:@image-url("icons/restart.svg");has-icon:true;enabled:root.can-browse;clicked=>{root.refresh-logs();}}}
                if root.page==6:VerticalLayout {alignment:center;horizontal-stretch:0;ConnectionBadge {text:root.tr(root.file-remote-loaded&&root.connected?"SFTP 已连接":"SFTP 未连接",root.english);phase:root.file-remote-loaded&&root.connected?2:0;}}
                if root.page==8:HorizontalBox {padding:0px;spacing:8px;
                    VerticalLayout {alignment:center;horizontal-stretch:0;ConnectionBadge {text:root.tr(root.monitor-status,root.english);phase:root.monitor-status-phase;}}
                    VerticalLayout {alignment:center;horizontal-stretch:0;ActionButton {text:root.tr("刷新",root.english);icon:@image-url("icons/restart.svg");has-icon:true;enabled:root.main-can-interact&&root.connected;clicked=>{root.monitor-refresh();}}}
                }
                if root.page==10&&root.ai-configured:HorizontalBox {padding:0px;spacing:8px;
                    VerticalLayout {alignment:center;horizontal-stretch:0;
                        Rectangle {
                            property <length> pad-l:CapsuleMetrics.pad-icon(30px, 14px);
                            property <length> pad-r:CapsuleMetrics.pad-text(30px);
                            min-width:44px;
                            max-width:root.terminal-visible?160px:240px;
                            preferred-width:ai-ws-pill-row.preferred-width + self.pad-l + self.pad-r;
                            height:30px;
                            horizontal-stretch:0;
                            border-radius:15px;
                            border-width:1px;
                            border-color:AppColors.edge;
                            background:ai-ws-pill-touch.has-hover?AppColors.soft:AppColors.card;
                            animate background {duration:AppColors.motion?140ms:0ms;}
                            accessible-role:button;
                            accessible-label:root.ai-session-workspace-name!=""?root.tr("打开工作区文件夹",root.english)+" · "+root.ai-session-workspace-name:root.tr("选择工作区",root.english);
                            accessible-enabled:root.main-can-interact;
                            accessible-action-default=>{if root.main-can-interact{root.ai-open-session-workspace();}}
                            ai-ws-pill-row:=HorizontalBox {
                                x:parent.pad-l;width:max(0px,parent.width - parent.pad-l - parent.pad-r);height:parent.height;padding:0px;spacing:CapsuleMetrics.gap(30px);
                                VerticalLayout {alignment:center;horizontal-stretch:0;
                                    Image {width:14px;height:14px;source:@image-url("icons/files.svg");colorize:AppColors.accent;}
                                }
                                Text {
                                    horizontal-stretch:1;
                                    y:CapsuleMetrics.text-y-nudge;
                                    text:root.ai-session-workspace-name!=""?root.ai-session-workspace-name:root.tr("选择工作区",root.english);
                                    font-size:12px;color:AppColors.ink;vertical-alignment:center;overflow:elide;
                                }
                            }
                            ai-ws-pill-touch:=TouchArea {
                                enabled:root.main-can-interact;
                                clicked=>{root.ai-open-session-workspace();}
                            }
                        }
                    }
                }
                if root.page==9:HorizontalBox {padding:0px;spacing:8px;
                    VerticalLayout {alignment:center;horizontal-stretch:0;ActionButton {text:root.tr("上传插件",root.english);icon:@image-url("icons/upload.svg");has-icon:true;enabled:root.main-can-interact;clicked=>{root.plugin-import();}}}
                    VerticalLayout {alignment:center;horizontal-stretch:0;ActionButton {text:root.tr("刷新目录",root.english);icon:@image-url("icons/restart.svg");has-icon:true;busy:root.plugin-loading&&root.plugin-items.length>0;enabled:root.main-can-interact&&!root.plugin-loading;clicked=>{root.plugin-refresh();}}}
                }
                if root.page==0:HorizontalBox {padding:0px;spacing:8px;
                    VerticalLayout {alignment:center;horizontal-stretch:0;ActionButton {text:root.tr("导入数据",root.english);busy:root.migration-busy;enabled:root.can-edit;clicked=>{root.migration-action(false);}}}
                    VerticalLayout {alignment:center;horizontal-stretch:0;ActionButton {text:root.tr("导出配置",root.english);enabled:root.can-edit;clicked=>{root.migration-action(true);}}}
                    VerticalLayout {alignment:center;horizontal-stretch:0;ActionButton {text:root.tr("添加设备",root.english);icon:@image-url("icons/plus.svg");has-icon:true;enabled:root.can-edit;clicked=>{root.new-device();}}}
                }
            }
            if root.page==0:device-page:=DevicesView {
                observe-motion:root.observe-motion;motion(a,c,p,w,b)=>{root.observed-advanced=a;root.observed-connection=c;root.observed-busy-phase=p;root.observed-busy-wave=w;root.observed-busy=b;}
                english:root.english;editable:root.can-edit;enabled:root.main-can-interact;busy:root.busy;connected:root.connected;discovering:root.discovering;devices:root.devices;found:root.found;
                selected-id<=>root.selected-id;name<=>root.device-name;host<=>root.host;port<=>root.port;username<=>root.username;auth<=>root.auth;key-path<=>root.key-path;password<=>root.password;remember<=>root.remember;
                advanced<=>root.advanced;display<=>root.display;xauthority<=>root.xauthority;error:root.error;detail:root.connection-detail;stage:root.connection-stage;details-open:root.connection-details-open;discovery-progress:root.discovery-progress;
                tr(s,e)=>{return root.tr(s,e);}select-device(id)=>{root.select-device(id);}select-found(host)=>{root.select-found(host);}discover=>{root.discover();}cancel-discovery=>{root.cancel-discovery();}choose-key=>{root.choose-key();}
                connect=>{root.connect-device();}disconnect=>{root.disconnect-device();}save=>{root.save-device();}remove=>{root.remove-device();}desktop=>{root.page=5;root.desktop-action("start");}
            }
            if root.page==3:LogsView {
                compact:root.compact-content;english:root.english;enabled:root.can-browse;loading:root.logs-loading;
                projects:root.log-projects;days:root.log-days;origin-index<=>root.log-origin-index;project-index<=>root.log-project-index;day-index<=>root.log-day-index;status-index<=>root.log-status-index;
                rows:root.log-rows;selectable:root.logs-selectable;all-checked<=>root.logs-all-checked;checked:root.logs-checked;
                back:root.logs-back;next:root.logs-next;summary:root.logs-summary;notice:root.logs-notice;message:root.logs-message;error:root.logs-error;
                selected:root.log-selected;reading:root.log-reading;command:root.log-command;output:root.log-output;warning:root.log-warning;file:root.log-file;left-facts:root.log-left-facts;right-facts:root.log-right-facts;
                tr(s,e)=>{return root.tr(s,e);}filter(o,p,d,s)=>{root.filter-logs(o,p,d,s);}refresh=>{root.refresh-logs();}select(id)=>{root.select-log(id);}toggle(id,c)=>{root.toggle-log(id,c);}all(c)=>{root.select-all-logs(c);}page(next)=>{root.log-page(next);}remove=>{root.remove-logs();}open=>{root.open-log-directory(true);}
            }
            if root.page==8:MonitorView {
                english:root.english;compact:root.compact-content;enabled:root.main-can-interact;connected:root.connected;
                status:root.monitor-status;status-phase:root.monitor-status-phase;
                kpis:root.monitor-kpis;cores:root.monitor-cores;storage:root.monitor-storage;
                networks:root.monitor-networks;facts:root.monitor-facts;
                rx-rate:root.monitor-rx-rate;tx-rate:root.monitor-tx-rate;rtt:root.monitor-rtt;
                cpu-path:root.monitor-cpu-path;memory-path:root.monitor-memory-path;
                tr(s,e)=>{return root.tr(s,e);}plot-resized(ratio)=>{root.monitor-plot-changed(ratio);}connect-device=>{root.page=0;}
            }
            if root.page==10:AiView {
                english:root.english;compact:root.compact-content;enabled:root.main-can-interact;connected:root.connected;preview-surface-dark:root.inline-glass?root.float-on-dark:AppColors.dark;scroll-btn-surface-dark:root.inline-glass?root.scroll-btn-on-dark:AppColors.dark;session-menu-surface-dark:root.inline-glass?root.session-menu-on-dark:AppColors.dark;device-name:root.connected-device-name;
                configured:root.ai-configured;sidebar-open<=>root.ai-sidebar-open;config-open<=>root.ai-config-open;
                streaming:root.ai-streaming;fetching-models:root.ai-fetching-models;status:root.ai-status;error:root.ai-error;
                channels:root.ai-channels;edit-channel-id:root.ai-edit-channel-id;
                preset-names:root.ai-preset-names;edit-preset-index<=>root.ai-edit-preset-index;edit-protocol<=>root.ai-edit-protocol;
                edit-name<=>root.ai-edit-name;edit-base-url<=>root.ai-edit-base-url;edit-api-key<=>root.ai-edit-api-key;
                edit-has-saved-key:root.ai-edit-has-saved-key;edit-key-hint:root.ai-edit-key-hint;
                edit-model<=>root.ai-edit-model;model-filter<=>root.ai-model-filter;fetched-models:root.ai-fetched-models;enabled-model-count:root.ai-enabled-model-count;total-fetched-model-count:root.ai-total-fetched-model-count;
                default-workspace:root.ai-default-workspace;config-message:root.ai-config-message;config-error:root.ai-config-error;
                edit-is-default:root.ai-edit-is-default;can-delete-channel:root.ai-can-delete-channel;
                sessions:root.ai-sessions;active-session-id:root.ai-active-session-id;active-session-title:root.ai-active-session-title;
                session-workspace:root.ai-session-workspace;session-workspace-name:root.ai-session-workspace-name;
                install-dir-summary:root.ai-install-dir-summary;
                model-options:root.ai-model-options;model-option-index<=>root.ai-model-option-index;reasoning-effort<=>root.ai-reasoning-effort;permission-mode<=>root.ai-permission-mode;
                model-confirmation-open:root.secondary-overlay-open||root.page!=10;
                model-overlay-mask:root.secondary-overlay-mask;
                glass-opacity:root.ai-glass-opacity;fade-color:root.ai-fade-color;has-wallpaper:root.ai-has-wallpaper;
                attachments:root.ai-attachments;queued-messages:root.ai-queued-messages;feed:root.ai-feed;file-changes:root.ai-file-changes;draft<=>root.ai-draft;scroll-revision:root.ai-scroll-revision;
                tps-text:root.ai-tps-text;cache-hit-text:root.ai-cache-hit-text;
                context-percent-text:root.ai-context-percent-text;context-arc-path:root.ai-context-arc-path;
                context-tone:root.ai-context-tone;context-tooltip:root.ai-context-tooltip;compacting:root.ai-compacting;
                tr(s,e)=>{return root.tr(s,e);}
                preset-changed(i)=>{root.ai-preset-changed(i);}protocol-changed(i)=>{root.ai-protocol-changed(i);}
                select-channel(id)=>{root.ai-select-channel(id);}new-channel=>{root.ai-new-channel();}
                delete-channel(id)=>{root.ai-delete-channel(id);}set-default-channel(id)=>{root.ai-set-default-channel(id);}
                clear-key=>{root.ai-clear-key();}fetch-models=>{root.ai-fetch-models();}
                toggle-fetched-model(m)=>{root.ai-toggle-fetched-model(m);}clear-visible-models=>{root.ai-clear-visible-models();}model-filter-changed(f)=>{root.ai-model-filter-changed(f);}
                pick-default-workspace=>{root.ai-pick-default-workspace();}save-config(enter)=>{root.ai-save-config(enter);}
                new-session=>{root.ai-new-session();}select-session(id)=>{root.ai-select-session(id);}delete-session(id)=>{root.ai-delete-session(id);}request-rename-session(id,title)=>{root.ai-rename-session-id=id;root.ai-rename-session-title=title;}request-delete-session(id,title)=>{root.ai-delete-session-id=id;root.ai-delete-session-title=title;}
                toggle-pin-session(id)=>{root.ai-toggle-pin-session(id);}refresh-session-times=>{root.ai-refresh-session-times();}
                pick-session-workspace=>{root.ai-pick-session-workspace();}reset-session-workspace=>{root.ai-reset-session-workspace();}
                select-model-option(i)=>{root.ai-select-model-option(i);}set-reasoning-effort(lv)=>{root.ai-set-reasoning-effort(lv);}set-permission-mode(i)=>{root.ai-set-permission-mode(i);}
                open-diff(tid,path)=>{root.ai-open-diff(tid,path);}revert-turn(tid)=>{root.ai-revert-turn(tid);}
                attach-files=>{root.ai-attach-files();}attach-folder=>{root.ai-attach-folder();}remove-attachment(id)=>{root.ai-remove-attachment(id);}
                composer-focus-ticket<=>root.ai-composer-focus-ticket;
                slash-suggestions(q,e)=>{return root.ai-slash-suggestions(q,e);}
                slash-name(label)=>{return root.ai-slash-name(label);}
                send=>{root.ai-send();}send-quick-prompt(p)=>{root.ai-send-quick-prompt(p);}stop=>{root.ai-stop();}
                steer-queued(id)=>{root.ai-steer-queued(id);}edit-queued(id)=>{root.ai-edit-queued(id);}delete-queued(id)=>{root.ai-delete-queued(id);}
                toggle-item(id)=>{root.ai-toggle-item(id);}copy-text(t)=>{root.ai-copy-text(t);}resend-message(id,t)=>{return root.ai-resend-message(id,t);}respond-approval(id,ok)=>{root.ai-respond-approval(id,ok);}stop-terminal=>{root.ai-stop-terminal-command();}compact-context=>{root.ai-compact();}
                step-turn(cur,dir)=>{return root.ai-step-turn(cur,dir);}session-menu-open-changed(open)=>{root.ai-session-menu-open=open;}preview-region-changed(r)=>{root.ai-preview-region=r;}scroll-btn-region-changed(r)=>{root.ai-scroll-btn-region=r;}session-menu-region-changed(r)=>{root.ai-session-menu-region=r;}
            }
            if root.page==9&&root.plugin-active-id=="":PluginsView {
                english:root.english;compact:root.compact-content;enabled:root.main-can-interact;loading:root.plugin-loading;
                filter<=>root.plugin-filter;status:root.plugin-status;error:root.plugin-error;items:root.plugin-items;
                tr(s,e)=>{return root.tr(s,e);}filter-changed(index)=>{root.plugin-filter-changed(index);}plugin-action(id,action)=>{root.plugin-action(id,action);}
            }
            if root.page==9&&root.plugin-active-id!="":DeclarativeView {
                english:root.english;compact:root.compact-content;enabled:root.main-can-interact;connected:root.connected;
                requires-device:root.decl-requires-device;layout-stack:root.decl-layout-stack;primary-ratio:root.decl-primary-ratio;
                video-fullscreen:root.decl-video-fullscreen;
                active-title:root.plugin-active-title;
                custom-caption:root.custom-caption&&!root.native-macos;window-restore:root.window-is-maximized||root.window-is-fullscreen;
                window-minimize=>{root.window-minimize();}
                window-toggle-maximize=>{root.window-toggle-maximize();}
                window-close=>{root.window-close();}
                window-drag-changed(region)=>{root.decl-drag-region=region;}
                toolbar-material:root.material-header;material-active:root.use-material-frame;material-solid:root.material-solid;material-strength:root.bg-material;
                error:root.decl-error;
                video-frame:root.decl-video-frame;has-video-frame:root.decl-has-video-frame;
                arena-platform-image:root.decl-arena-platform-image;has-arena-platform-image:root.decl-has-arena-platform-image;
                primary-blocks:root.decl-primary-blocks;secondary-blocks:root.decl-secondary-blocks;
                tr(s,e)=>{return root.tr(s,e);}
                set-int(k,v)=>{root.decl-set-int(k,v);}
                set-float(k,v)=>{root.decl-set-float(k,v);}
                set-bool(k,v)=>{root.decl-set-bool(k,v);}
                set-string(k,v)=>{root.decl-set-string(k,v);}
                trigger-action(a,i,p)=>{root.decl-trigger-action(a,i,p);}
                pick-directory(k,a)=>{root.decl-pick-directory(k,a);}
                copy-text(t)=>{root.decl-copy-text(t);}
                toggle-fullscreen(full)=>{root.decl-toggle-fullscreen(full);}
                connect-device=>{root.page=0;}
            }
            if root.page==6:FilesView {compact:root.compact-content;
                english:root.english;enabled:root.main-can-interact;connected:root.connected;busy:root.file-mutating;
                geometry-ticket:root.file-geometry-ticket;drives:root.file-drives;drive-index<=>root.file-drive-index;drive(n)=>{root.files-drive(n);}geometry(i,a)=>{if i==0{root.file-local-area=a;}else{root.file-remote-area=a;}}
                drop-side:root.file-drop-side;drop-row:root.file-drop-row;drop-label:root.file-drop-label;
                local-rows:root.file-local-rows;remote-rows:root.file-remote-rows;
                local-path<=>root.file-local-path;remote-path<=>root.file-remote-path;
                local-folder<=>root.file-local-folder;remote-folder<=>root.file-remote-folder;
                local-message:root.file-local-message;remote-message:root.file-remote-message;
                local-loading:root.file-local-loading;remote-loading:root.file-remote-loading;
                local-loaded:root.file-local-loaded;remote-loaded:root.file-remote-loaded;
                local-selected:root.file-local-selected;remote-selected:root.file-remote-selected;
                copy-path-enabled:root.file-copy-path-enabled;
                status:root.file-status;current:root.file-current;numbers:root.file-numbers;error:root.file-error;progress:root.file-progress;rate<=>root.file-rate;
                tr(s,e)=>{return root.tr(s,e);}action(i,a)=>{root.files-action(i,a);}choose(i,n,c,s)=>{root.files-choose(i,n,c,s);}all(i,c)=>{root.files-all(i,c);}open(i,n)=>{root.files-open(i,n);}
            }
            if root.page==5:DesktopView {
                expanded:root.desktop-expanded;toggle-expanded=>{root.desktop-expand(!root.desktop-expanded);}tools-open-changed(open)=>{root.desktop-tools-open=open;}menu-region-changed(r)=>{root.desktop-menu-region=r;}surface-dark:root.inline-glass?root.float-on-dark:AppColors.dark;
                custom-caption:root.custom-caption&&!root.native-macos;window-restore:root.window-is-maximized||root.window-is-fullscreen;
                window-minimize=>{root.window-minimize();}
                window-toggle-maximize=>{root.window-toggle-maximize();}
                window-close=>{root.window-close();}
                window-drag-changed(region)=>{root.desktop-drag-region=region;}
                toolbar-material:root.material-header;material-active:root.use-material-frame;material-solid:root.material-solid;material-strength:root.bg-material;
                english:root.english;enabled:root.main-can-interact;connected:root.connected;active:root.desktop-active;wanted:root.desktop-wanted;ready:root.desktop-ready;
                mode:root.desktop-mode;fit<=>root.desktop-fit;read-only<=>root.desktop-readonly;frame:root.desktop-frame;source-width:root.desktop-source-width;source-height:root.desktop-source-height;
                cursor:root.desktop-cursor;cursor-known:root.desktop-cursor-known;cursor-width:root.desktop-cursor-width;cursor-height:root.desktop-cursor-height;cursor-hot-x:root.desktop-cursor-hot-x;cursor-hot-y:root.desktop-cursor-hot-y;
                status:root.desktop-status;error:root.desktop-error;clipboard-available:root.desktop-clipboard-available;focus-revision:root.desktop-focus-revision;
                tr(s,e)=>{return root.tr(s,e);}action(name)=>{root.desktop-action(name);}quality(index)=>{root.set-desktop-mode(index);}readonly-changed=>{root.desktop-readonly-changed();}reboot=>{root.system-action("reboot");}
                pointer(x,y,w,h,b,d)=>{root.desktop-pointer(x,y,w,h,b,d);}motion(x,y,w,h)=>{root.desktop-motion(x,y,w,h);}wheel(x,y,w,h,b,n)=>{root.desktop-wheel(x,y,w,h,b,n);}
                key(value,ctrl,alt,shift)=>{return root.desktop-key(value,ctrl,alt,shift);}text(value)=>{root.desktop-text(value);}focused(value)=>{root.desktop-focused(value);}
            }

                }
            }
            resize-handle:=Rectangle {visible:root.terminal-visible;x:terminal-panel.x - 12px;y:terminal-panel.y;width:12px;height:terminal-panel.height;background:transparent;
                property <length> origin;property <length> original-width;
                accessible-role:slider;accessible-label:root.tr("调整终端侧栏宽度",root.english);accessible-value:round(root.drawer-width/1px);accessible-value-minimum:320;accessible-value-maximum:root.drawer-maximum/1px;
                accessible-action-increment=>{root.drawer-preferred=min(root.drawer-maximum,root.drawer-width+24px);}accessible-action-decrement=>{root.drawer-preferred=max(320px,root.drawer-width - 24px);}
                forward-focus:resize-keys;
                Rectangle {x:4px;y:parent.height/2 - 22px;width:4px;height:44px;border-radius:2px;background:resize-touch.has-hover?AppColors.accent.with-alpha(0.35):transparent;}
                resize-keys:=FocusScope {enabled:root.terminal-visible&&root.main-can-interact;key-pressed(event)=>{if event.text==Key.LeftArrow{root.drawer-preferred=min(root.drawer-maximum,root.drawer-width+24px);return accept;}if event.text==Key.RightArrow{root.drawer-preferred=max(320px,root.drawer-width - 24px);return accept;}if event.text==Key.Home{root.drawer-preferred=320px;return accept;}if event.text==Key.End{root.drawer-preferred=root.drawer-maximum;return accept;}return reject;}}
                resize-touch:=TouchArea {enabled:root.main-can-interact;mouse-cursor:ew-resize;changed pressed=>{root.drawer-resizing=self.pressed;}pointer-event(event)=>{if event.kind==PointerEventKind.down&&event.button==PointerEventButton.left{resize-keys.focus();resize-handle.origin=self.absolute-position.x+self.mouse-x;resize-handle.original-width=root.drawer-width;}}moved=>{if self.pressed{root.drawer-preferred=min(root.drawer-maximum,max(320px,resize-handle.original-width + resize-handle.origin - self.absolute-position.x - self.mouse-x));}}double-clicked=>{root.drawer-preferred=-1px;}}
            }
            terminal-panel:=MaterialPanel {visible:root.page!=0&&!root.stage-expanded&&(root.terminal-open||root.drawer-space>0px);opacity:min(1,root.drawer-space/(root.drawer-width+14px));x:parent.width - root.drawer-space - 2px;y:root.body-top;width:root.drawer-width;height:parent.height - root.body-top - 16px;surface-dark:root.inline-glass?root.work-on-dark:AppColors.dark;material:root.material-terminal;active:root.use-material-frame;strength:root.bg-material;solid:root.material-solid;
                VerticalBox {padding:12px;spacing:8px;
                    terminal-view:=TerminalView {
                tabs:root.terminal-tabs;active:root.terminal-active;active-index:root.terminal-active-index;cells:root.terminal-cells;
                cursor-column:root.terminal-cursor-column;cursor-row:root.terminal-cursor-row;cursor-visible:root.terminal-cursor-visible;
                phase:root.terminal-phase;status:root.terminal-status;info:root.terminal-information;error:root.terminal-error;log-status:root.terminal-log-status;log-error:root.terminal-log-error;
                connected:root.connected;busy:root.terminal-busy;loading:root.terminal-loading;drawer-visible:root.terminal-visible;sending:root.terminal-sending;enabled:root.main-can-interact;english:root.english;surface-dark:root.inline-glass?root.terminal-float-on-dark:AppColors.dark;
                history-lines:root.terminal-history-lines;history-offset:root.terminal-history-offset;
                draft<=>root.terminal-draft;project<=>root.terminal-project;
                completions:root.terminal-completions;completion-index:root.terminal-completion-index;
                completion-loading:root.terminal-completion-loading;completion-truncated:root.terminal-completion-truncated;
                command-caret:root.terminal-command-caret;command-revision:root.terminal-command-revision;
                tr(s,e)=>{return root.tr(s,e);}
                close-tab(key)=>{root.terminal-close-tab(key);}select-tab(key)=>{root.terminal-select(key);}request-rename-tab(key,custom,fallback)=>{root.terminal-rename-key=key;root.terminal-rename-name=custom;root.terminal-rename-default=fallback;root.terminal-rename-had-custom=custom!="";}action(name)=>{root.terminal-action(name);}connect-device=>{root.page=0;}
                copy=>{root.terminal-copy();}paste=>{root.terminal-paste();}scroll(n)=>{root.terminal-scroll(n);}
                select(x,y,x2,y2)=>{root.terminal-selection(x,y,x2,y2);}resize-grid(x,y)=>{root.terminal-resize(x,y);}
                committed(value)=>{root.terminal-committed(value);}key(value,ctrl,alt,shift)=>{return root.terminal-key(value,ctrl,alt,shift);}
                draft-edited(value,cursor)=>{root.terminal-draft-edited(value,cursor);}project-edited(value)=>{root.terminal-project-edited(value);}
                editor-key(value,ctrl,shift,alt,expanded)=>{return root.terminal-editor-key(value,ctrl,shift,alt,expanded);}
                editor-focused(value)=>{root.terminal-editor-focused(value);}choose-completion(index)=>{root.terminal-choose-completion(index);}
                send-command=>{root.terminal-send-command();}configure-program=>{root.terminal-program-open();}run-program=>{root.terminal-program-run();}actions-open-changed(open)=>{root.terminal-actions-open=open;}
            }
                }
            }
        }
        }
        Rectangle {visible:root.ai-config-visible;background:transparent;
            Rectangle {background:#233450.with-alpha(0.13);}
            TouchArea {enabled:root.ai-config-visible&&root.can-interact;clicked=>{root.ai-config-open=false;}}
            ai-config-panel:=MaterialPanel {x:(parent.width - self.width)/2;y:(parent.height - self.height)/2+(1-root.ai-config-progress)*12px;width:min(820px,parent.width - 64px);height:min(720px,parent.height - 48px);glass-slot:2;active:root.use-material-frame;strength:128;solid:root.material-solid||(!root.inline-glass&&!root.native-material);
                TouchArea {}
                ai-config-focus:=FocusScope {enabled:root.dialog-kind==0&&root.ai-config-visible;
                    key-pressed(event)=>{if ContextMenu.handle-key(event.text){return accept;}if event.text==Key.Escape{root.ai-config-open=false;return accept;}return reject;}
                    AiConfigModalBody {
                        english:root.english;enabled:root.can-interact;fetching-models:root.ai-fetching-models;
                        channels:root.ai-channels;edit-channel-id:root.ai-edit-channel-id;
                        preset-names:root.ai-preset-names;edit-preset-index<=>root.ai-edit-preset-index;edit-protocol<=>root.ai-edit-protocol;
                        edit-name<=>root.ai-edit-name;edit-base-url<=>root.ai-edit-base-url;edit-api-key<=>root.ai-edit-api-key;
                        edit-has-saved-key:root.ai-edit-has-saved-key;edit-key-hint:root.ai-edit-key-hint;
                        edit-model<=>root.ai-edit-model;model-filter<=>root.ai-model-filter;fetched-models:root.ai-fetched-models;enabled-model-count:root.ai-enabled-model-count;total-fetched-model-count:root.ai-total-fetched-model-count;
                        default-workspace:root.ai-default-workspace;session-workspace:root.ai-session-workspace;
                        config-message:root.ai-config-message;config-error:root.ai-config-error;
                        edit-is-default:root.ai-edit-is-default;can-delete-channel:root.ai-can-delete-channel;
                        tr(s,e)=>{return root.tr(s,e);}
                        close=>{root.ai-config-open=false;}
                        preset-changed(i)=>{root.ai-preset-changed(i);}protocol-changed(i)=>{root.ai-protocol-changed(i);}
                        select-channel(id)=>{root.ai-select-channel(id);}new-channel=>{root.ai-new-channel();}
                        delete-channel(id)=>{root.ai-delete-channel(id);}set-default-channel(id)=>{root.ai-set-default-channel(id);}
                        clear-key=>{root.ai-clear-key();}fetch-models=>{root.ai-fetch-models();}
                        toggle-fetched-model(m)=>{root.ai-toggle-fetched-model(m);}clear-visible-models=>{root.ai-clear-visible-models();}model-filter-changed(f)=>{root.ai-model-filter-changed(f);}
                        pick-default-workspace=>{root.ai-pick-default-workspace();}pick-session-workspace=>{root.ai-pick-session-workspace();}reset-session-workspace=>{root.ai-reset-session-workspace();}
                        save-config(enter)=>{root.ai-save-config(enter);}
                    }
                }
            }
        }
        Rectangle {visible:root.ai-delete-visible;background:transparent;
            Rectangle {background:#233450.with-alpha(0.13);}
            TouchArea {enabled:root.ai-delete-visible&&root.can-interact;clicked=>{root.ai-delete-session-id="";root.ai-delete-session-title="";}}
            ai-delete-panel:=MaterialPanel {x:(parent.width - self.width)/2;y:(parent.height - self.height)/2+(1-root.ai-delete-progress)*10px;width:min(420px,parent.width - 64px);height:ai-del-body.preferred-height;glass-slot:2;active:root.use-material-frame;strength:128;solid:root.material-solid||(!root.inline-glass&&!root.native-material);
                TouchArea {}
                ai-delete-focus:=FocusScope {enabled:root.dialog-kind==0&&root.ai-delete-visible;
                    key-pressed(event)=>{if ContextMenu.handle-key(event.text){return accept;}if event.text==Key.Escape{root.ai-delete-session-id="";root.ai-delete-session-title="";return accept;}return reject;}
                    ai-del-body:=AiDeleteConfirmBody {
                        english:root.english;session-title:root.ai-delete-session-title;
                        tr(s,e)=>{return root.tr(s,e);}
                        cancel=>{root.ai-delete-session-id="";root.ai-delete-session-title="";}
                        confirm=>{let id=root.ai-delete-session-id;root.ai-delete-session-id="";root.ai-delete-session-title="";root.ai-delete-session(id);}
                    }
                }
            }
        }
        Rectangle {visible:root.ai-rename-visible;background:transparent;
            Rectangle {background:#233450.with-alpha(0.13);}
            TouchArea {enabled:root.ai-rename-visible&&root.can-interact;clicked=>{root.ai-rename-session-id="";root.ai-rename-session-title="";}}
            ai-rename-panel:=MaterialPanel {x:(parent.width - self.width)/2;y:(parent.height - self.height)/2+(1-root.ai-rename-progress)*10px;width:min(420px,parent.width - 64px);height:ai-rename-body.preferred-height;glass-slot:2;active:root.use-material-frame;strength:128;solid:root.material-solid||(!root.inline-glass&&!root.native-material);
                TouchArea {}
                FocusScope {enabled:root.dialog-kind==0&&root.ai-rename-visible;
                    FocusScope {width:0px;height:0px;changed has-focus=>{if self.has-focus{ai-rename-body.focus-last();}}}
                    key-pressed(event)=>{if ContextMenu.handle-key(event.text){return accept;}if event.text==Key.Escape{root.ai-rename-session-id="";root.ai-rename-session-title="";return accept;}return reject;}
                    ai-rename-body:=AiRenameSessionBody {
                        english:root.english;session-title<=>root.ai-rename-session-title;
                        tr(s,e)=>{return root.tr(s,e);}
                        cancel=>{root.ai-rename-session-id="";root.ai-rename-session-title="";}
                        confirm=>{let id=root.ai-rename-session-id;let title=root.ai-rename-session-title;root.ai-rename-session-id="";root.ai-rename-session-title="";root.ai-rename-session(id,title);}
                    }
                    FocusScope {width:0px;height:0px;changed has-focus=>{if self.has-focus{ai-rename-body.focus();}}}
                }
            }
        }
        Rectangle {visible:root.terminal-rename-visible;background:transparent;
            Rectangle {background:#233450.with-alpha(0.13);}
            TouchArea {enabled:root.terminal-rename-visible&&root.can-interact;clicked=>{root.terminal-rename-key="";root.terminal-rename-name="";root.terminal-rename-default="";root.terminal-rename-had-custom=false;}}
            terminal-rename-panel:=MaterialPanel {x:(parent.width - self.width)/2;y:(parent.height - self.height)/2+(1-root.terminal-rename-progress)*10px;width:min(420px,parent.width - 64px);height:terminal-rename-body.preferred-height;glass-slot:2;active:root.use-material-frame;strength:128;solid:root.material-solid||(!root.inline-glass&&!root.native-material);
                TouchArea {}
                FocusScope {enabled:root.dialog-kind==0&&root.terminal-rename-visible;
                    FocusScope {width:0px;height:0px;changed has-focus=>{if self.has-focus{terminal-rename-body.focus-last();}}}
                    key-pressed(event)=>{if ContextMenu.handle-key(event.text){return accept;}if event.text==Key.Escape{root.terminal-rename-key="";root.terminal-rename-name="";root.terminal-rename-default="";root.terminal-rename-had-custom=false;return accept;}return reject;}
                    terminal-rename-body:=TerminalRenameBody {
                        english:root.english;tab-name<=>root.terminal-rename-name;default-title:root.terminal-rename-default;has-custom-name:root.terminal-rename-had-custom;
                        tr(s,e)=>{return root.tr(s,e);}
                        cancel=>{root.terminal-rename-key="";root.terminal-rename-name="";root.terminal-rename-default="";root.terminal-rename-had-custom=false;}
                        confirm=>{let key=root.terminal-rename-key;let name=root.terminal-rename-name;root.terminal-rename-key="";root.terminal-rename-name="";root.terminal-rename-default="";root.terminal-rename-had-custom=false;root.terminal-rename-tab(key,name);}
                    }
                    FocusScope {width:0px;height:0px;changed has-focus=>{if self.has-focus{terminal-rename-body.focus();}}}
                }
            }
        }
        Rectangle {visible:root.ai-diff-visible;background:transparent;
            Rectangle {background:#233450.with-alpha(0.13);}
            TouchArea {enabled:root.ai-diff-visible&&root.can-interact;clicked=>{root.ai-diff-open=false;}}
            ai-diff-panel:=MaterialPanel {x:(parent.width - self.width)/2;y:(parent.height - self.height)/2+(1-root.ai-diff-progress)*12px;width:min(820px,parent.width - 64px);height:min(620px,parent.height - 64px);glass-slot:2;active:root.use-material-frame;strength:128;solid:root.material-solid||(!root.inline-glass&&!root.native-material);
                TouchArea {}
                ai-diff-focus:=FocusScope {enabled:root.dialog-kind==0&&root.ai-diff-visible;
                    FocusScope {width:0px;height:0px;changed has-focus=>{if self.has-focus{ai-diff-close.focus();}}}
                    key-pressed(event)=>{if ContextMenu.handle-key(event.text){return accept;}if event.text==Key.Escape{root.ai-diff-open=false;return accept;}return reject;}
                    ai-diff-body:=AiDiffModalBody {
                        english:root.english;enabled:root.can-interact&&!root.ai-streaming;
                        summary-title:root.ai-diff-summary-title;added-text:root.ai-diff-added-text;removed-text:root.ai-diff-removed-text;reverted:root.ai-diff-reverted;
                        files:root.ai-diff-files;selected-path:root.ai-diff-selected-path;lines:root.ai-diff-lines;
                        tr(s,e)=>{return root.tr(s,e);}
                        select-file(p)=>{root.ai-select-diff-file(p);}
                        revert=>{root.ai-revert-turn(root.ai-diff-turn-id);}
                    }
                    // Keep Close in the header and last in the dialog's focus order.
                    ai-diff-close:=DesktopTool {x:ai-diff-body.x+ai-diff-body.close-x;y:ai-diff-body.y+ai-diff-body.close-y;width:30px;height:30px;show-text:false;label:root.tr("关闭",root.english);icon:@image-url("icons/close.svg");clicked=>{root.ai-diff-open=false;}}
                    FocusScope {width:0px;height:0px;changed has-focus=>{if self.has-focus{ai-diff-body.focus-first();}}}
                }
            }
        }
        Rectangle {visible:root.ai-switch-model-visible;background:transparent;
            Rectangle {background:#233450.with-alpha(0.13);}
            TouchArea {enabled:root.ai-switch-model-visible&&root.can-interact;clicked=>{root.ai-switch-model-open=false;root.ai-switch-model-index=-1;}}
            ai-switch-panel:=MaterialPanel {x:(parent.width - self.width)/2;y:(parent.height - self.height)/2+(1-root.ai-switch-model-progress)*10px;width:min(440px,parent.width - 64px);height:ai-switch-body.preferred-height;glass-slot:2;active:root.use-material-frame;strength:128;solid:root.material-solid||(!root.inline-glass&&!root.native-material);
                TouchArea {}
                ai-switch-focus:=FocusScope {enabled:root.dialog-kind==0&&root.ai-switch-model-visible;
                    key-pressed(event)=>{if ContextMenu.handle-key(event.text){return accept;}if event.text==Key.Escape{root.ai-switch-model-open=false;root.ai-switch-model-index=-1;return accept;}return reject;}
                    ai-switch-body:=AiModelSwitchConfirmBody {
                        english:root.english;from-model:root.ai-switch-model-from;to-model:root.ai-switch-model-to;
                        tr(s,e)=>{return root.tr(s,e);}
                        cancel=>{root.ai-switch-model-open=false;root.ai-switch-model-index=-1;}
                        confirm=>{let idx=root.ai-switch-model-index;root.ai-switch-model-open=false;root.ai-switch-model-index=-1;root.ai-confirm-model-switch(idx);}
                    }
                }
            }
        }
        Rectangle {
            visible: root.ai-high-risk-visible;
            background: #23345021;
            TouchArea {}
            ai-high-risk-panel:=MaterialPanel {
                x: (parent.width - self.width) / 2;
                y: (parent.height - self.height) / 2;
                width: min(560px, parent.width - 48px);
                height: high-risk-card.preferred-height;
                glass-slot: 2;
                active: root.use-material-frame;
                strength: 128;
                solid: root.material-solid || (!root.inline-glass && !root.native-material);
                ai-high-risk-focus := FocusScope {
                    enabled: root.ai-high-risk-visible;
                    key-pressed(event) => {
                        if event.text == Key.Escape {
                            root.ai-respond-approval(root.ai-high-risk-approval.approval-id, 0);
                            return accept;
                        }
                        return reject;
                    }
                    high-risk-card := AiFeedCard {
                        item: root.ai-high-risk-approval;
                        english: root.english;
                        interactive: root.ai-high-risk-visible;
                        tr(s,e) => { return root.tr(s,e); }
                        respond-approval(id,ok) => { root.ai-respond-approval(id,ok); }
                    }
                }
            }
        }
        Rectangle {visible:root.settings-preparing||root.settings-open;background:transparent;
            Rectangle {visible:root.settings-open;background:#233450.with-alpha(0.13);}
            TouchArea {enabled:root.settings-open&&root.can-interact;clicked=>{root.settings-open=false;}}
            settings-panel:=MaterialPanel {x:(parent.width - self.width)/2;y:(parent.height - self.height)/2+(1-root.settings-progress)*12px;width:min(840px,parent.width - 64px);height:min(672px,parent.height - 56px);glass-slot:1;surface-dark:root.inline-glass?root.settings-on-dark:AppColors.dark;active:root.use-material-frame&&!root.settings-preparing;strength:128;solid:root.material-solid||(!root.inline-glass&&!root.native-material);
                opacity:root.settings-preparing?0.001:1.0;
                TouchArea {}
                settings-focus:=FocusScope {enabled:root.dialog-kind==0&&root.settings-open;
                    FocusScope {width:0px;height:0px;changed has-focus=>{if self.has-focus{settings-close.focus();}}}
                    key-pressed(event)=>{if ContextMenu.handle-key(event.text){return accept;}if event.text==Key.Escape{root.settings-open=false;return accept;}return reject;}
                    HorizontalBox {padding:0px;spacing:0px;
                        Rectangle {width:174px;horizontal-stretch:0;background:transparent;
                            VerticalBox {padding-left:16px;padding-right:16px;padding-top:24px;padding-bottom:24px;spacing:16px;
                                Text {text:root.tr("设置",root.english);font-size:20px;font-weight:AppColors.bold-weight;color:AppColors.ink;height:44px;vertical-stretch:0;}
                                Rectangle {height:192px;vertical-stretch:0;background:transparent;accessible-role:tab-list;
                                    property <int> active-set-idx:root.settings-hover-index>=0?root.settings-hover-index:root.settings-section;
                                    settings-pill:=Rectangle {
                                        property <length> pw:root.inline-glass?(root.settings-bubble-w * 1px):parent.width;
                                        property <length> ph:root.inline-glass?(root.settings-bubble-h * 1px):42px;
                                        x:(parent.width - pw)/2;
                                        y:root.inline-glass?(root.settings-bubble-cy * 1px - ph/2):(root.settings-section*50px);
                                        width:pw;height:ph;
                                        border-radius:root.inline-glass?(12px + root.settings-morph * 8px):12px;
                                        background:root.inline-glass?(AppColors.dark?(root.settings-on-dark?rgba(255,255,255,0.18):rgba(15,23,42,0.20)):(root.settings-on-dark?rgba(255,255,255,0.20):rgba(255,255,255,0.64))):AppColors.field;
                                        opacity:root.inline-glass&&!root.material-solid?clamp(1.0 - root.settings-morph,0.0,1.0):1.0;
                                        animate y {duration:!root.inline-glass&&AppColors.motion?320ms:0ms;easing:cubic-bezier(0.16,1,0.3,1);}
                                    }
                                    settings-general:=SettingsTab {y:0px;width:parent.width;shared-selection:true;surface-dark:root.inline-glass?root.settings-on-dark:AppColors.dark;text:root.tr("通用",root.english);icon:@image-url("icons/general.svg");selected:active-set-idx==0;enabled:root.can-interact;clicked=>{root.settings-section=0;}}
                                    settings-storage:=SettingsTab {y:50px;width:parent.width;shared-selection:true;surface-dark:root.inline-glass?root.settings-on-dark:AppColors.dark;text:root.tr("存储",root.english);icon:@image-url("icons/files.svg");selected:active-set-idx==1;enabled:root.can-interact;clicked=>{root.settings-section=1;}}
                                    settings-skills:=SettingsTab {y:100px;width:parent.width;shared-selection:true;surface-dark:root.inline-glass?root.settings-on-dark:AppColors.dark;text:root.tr("技能",root.english);icon:@image-url("icons/plugins.svg");selected:active-set-idx==2;enabled:root.can-interact;clicked=>{root.settings-section=2;}}
                                    settings-about:=SettingsTab {y:150px;width:parent.width;shared-selection:true;surface-dark:root.inline-glass?root.settings-on-dark:AppColors.dark;text:root.tr("关于",root.english);icon:@image-url("icons/about.svg");selected:active-set-idx==3;enabled:root.can-interact;clicked=>{root.settings-section=3;}}
                                    // Slot 5: Active vertical jelly crystal bubble over intact settings-panel glass!
                                    if root.inline-glass&&!root.material-solid&&root.settings-morph>0.005:Rectangle {
                                        property <length> pw:root.settings-bubble-w * 1px;
                                        property <length> ph:root.settings-bubble-h * 1px;
                                        x:(parent.width - pw)/2;
                                        y:root.settings-bubble-cy * 1px - ph/2;
                                        width:pw;height:ph;
                                        opacity:root.settings-morph;
                                        background:root.settings-on-dark?#070dc501:#070d4501;
                                    }
                                    TouchArea {
                                        x:0px;y:0px;width:parent.width;height:parent.height;
                                        enabled:root.can-interact;
                                        mouse-cursor:MouseCursor.pointer;
                                        pointer-event(ev)=>{
                                            if ev.button==PointerEventButton.left{
                                                let ly=self.mouse-y/1px;
                                                if ev.kind==PointerEventKind.down{
                                                    root.settings-pointer(0,ly);
                                                } else if ev.kind==PointerEventKind.up||ev.kind==PointerEventKind.cancel{
                                                    root.settings-pointer(2,ly);
                                                }
                                            }
                                        }
                                        moved=>{if self.pressed{root.settings-pointer(1,self.mouse-y/1px);}}
                                    }
                                }
                                Rectangle {background:transparent;vertical-stretch:1;}
                            }
                        }
                        VerticalBox {padding:22px;spacing:14px;
                            HorizontalBox {padding:0px;vertical-stretch:0;
                                Text {text:root.tr(root.settings-section==0?"通用":root.settings-section==1?"存储":root.settings-section==2?"技能与规则":"关于",root.english);font-size:18px;font-weight:AppColors.bold-weight;color:AppColors.ink;}
                                Rectangle {background:transparent;horizontal-stretch:1;}
                            }
                            if root.settings-error!="":Text {text:root.tr(root.settings-error,root.english);color:AppColors.danger;wrap:word-wrap;vertical-stretch:0;}
                            if root.logs-error!=""&&root.settings-section==1:Text {text:root.tr(root.logs-error,root.english);color:AppColors.danger;wrap:word-wrap;vertical-stretch:0;}
                            SlimScrollView {viewport-width:self.visible-width;viewport-height:settings-content.preferred-height;vertical-scrollbar-policy:always-off;horizontal-scrollbar-policy:always-off;
                                settings-content:=VerticalBox {y:(1-root.settings-content-phase)*5px;min-width:0px;padding:0px;padding-right:2px;spacing:12px;
                                    if root.settings-section==0:VerticalBox {padding:0px;spacing:12px;
                    HorizontalBox {padding:0px;height:38px;vertical-stretch:0;Text {text:root.tr("语言",root.english);color:AppColors.ink;font-size:13px;vertical-alignment:center;}ComboBox {controlled:true;width:150px;horizontal-stretch:0;model:["简体中文","English"];current-index:root.english?1:0;enabled:root.can-interact&&root.settings-open;selected(index)=>{root.set-language(index);}}}
                    HorizontalBox {padding:0px;height:38px;vertical-stretch:0;Text {text:root.tr("主题色彩",root.english);color:AppColors.ink;font-size:13px;vertical-alignment:center;}ComboBox {controlled:true;width:150px;horizontal-stretch:0;model:[root.tr("浅蓝",root.english),root.tr("绿色",root.english),root.tr("石墨",root.english)];current-index:root.theme;enabled:root.can-interact&&root.settings-open;selected(index)=>{root.set-theme(index);}}}
                    HorizontalBox {padding:0px;height:38px;vertical-stretch:0;Text {text:root.tr("外观",root.english);color:AppColors.ink;font-size:13px;vertical-alignment:center;}SegmentedChoice {width:260px;model:[root.tr("浅色",root.english),root.tr("深色",root.english),root.tr("跟随系统",root.english)];current-index:root.appearance;enabled:root.can-interact&&root.settings-open;selected(index)=>{root.set-appearance(index);}}}
                    GlassSettings {english:root.english;enabled:root.glass-loaded&&root.can-interact&&!root.bg-busy;quality<=>root.glass-quality;material<=>root.bg-material;adaptive-text<=>root.adaptive-text;error:root.glass-error;notice:root.material-status;tr(s,e)=>{return root.tr(s,e);}update(finished)=>{root.glass-controls(finished);}}
                    background-settings:=BackgroundSettings {focus-ticket:root.color-focus-ticket;compact:true;video:root.bg-video;english:root.english;enabled:root.can-interact&&!root.busy;busy:root.bg-busy&&root.painted-dialog!=8;cancellable:root.bg-cancellable;
                        frame:root.bg-frame;has-frame:root.bg-has-frame&&!root.bg-color-preview;color:root.bg-color-preview?root.bg-picker-color:root.bg-custom?root.bg-color:AppColors.dark?#121418:root.bg-color;source-width:root.bg-width;source-height:root.bg-height;
                        window-aspect:max(0.5,min(2.8,(root.width/1px)/max(1.0,root.height/1px)));
                        crop-x:root.bg-saved-crop-x;crop-y:root.bg-saved-crop-y;crop-width:root.bg-saved-crop-width;crop-height:root.bg-saved-crop-height;
                        hex<=>root.bg-hex;volume<=>root.bg-volume;status:root.bg-status;error:root.bg-error;
                        tr(s,e)=>{return root.tr(s,e);}picker-position(x,y)=>{root.color-anchor-x=x*1px;root.color-anchor-y=y*1px;}action(s)=>{root.bg-action(s);}controls=>{root.bg-controls();}
                    }

                                    }
                                    if root.settings-section==1:VerticalBox {padding:0px;spacing:12px;
                        Text {text:root.tr("板端运行环境",root.english);font-size:14px;font-weight:AppColors.bold-weight;color:AppColors.ink;}
                        environment-computer:=EnvironmentOption {text:root.tr("电脑下载后传输",root.english);detail:root.tr("电脑联网下载并缓存，通过 SSH 传给设备",root.english);selected:root.environment-source==0;enabled:root.can-interact;clicked=>{root.set-environment(0);}move=>{root.set-environment(1);environment-board.focus();}}
                        environment-board:=EnvironmentOption {text:root.tr("板端自行下载",root.english);detail:root.tr("设备通过自己的网络访问软件源",root.english);selected:root.environment-source==1;enabled:root.can-interact;clicked=>{root.set-environment(1);}move=>{root.set-environment(0);environment-computer.focus();}}
                        Rectangle {height:1px;vertical-stretch:0;background:AppColors.edge;}
                        Text {text:root.tr("运行日志",root.english);font-size:14px;font-weight:AppColors.bold-weight;color:AppColors.ink;}
                        Rectangle {height:106px;vertical-stretch:0;background:AppColors.inset;border-radius:12px;border-width:1px;border-color:AppColors.edge;
                            VerticalBox {padding:12px;spacing:8px;
                                Text {text:root.tr("保存位置",root.english);font-size:11px;color:AppColors.muted;}
                                Text {text:root.log-directory;color:AppColors.ink;font-size:11px;overflow:elide;}
                                HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;
                                    settings-open-directory:=ActionButton {text:root.tr("打开目录",root.english);enabled:!root.logs-mutating&&root.can-interact;clicked=>{root.open-log-directory(false);}}
                                    ActionButton {text:root.tr("更换位置",root.english);enabled:!root.logs-mutating&&root.can-interact;clicked=>{root.choose-log-directory();}}
                                    Rectangle {background:transparent;horizontal-stretch:1;}
                                }
                            }
                        }
                        Text {text:root.tr("存储上限（MiB）",root.english);font-size:11px;color:AppColors.muted;}
                        HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;
                            LineEdit {text<=>root.log-limit;enabled:root.can-interact;label:root.tr("日志上限（MiB）",root.english);}
                            ActionButton {text:root.tr("保存上限",root.english);enabled:root.can-interact;clicked=>{root.save-log-limit(root.log-limit);}}
                            Text {text:root.log-usage-known?root.tr("已用",root.english)+" "+root.log-usage:root.logs-loading?root.tr("正在读取…",root.english):"";font-size:11px;color:AppColors.muted;vertical-alignment:center;horizontal-stretch:0;}
                        }
                        Text {text:root.tr("留空表示不限；自动清理最早的已结束日志，保留正在记录的日志。",root.english);font-size:11px;color:AppColors.muted;wrap:word-wrap;}
                    }
                                    if root.settings-section==2:VerticalBox {padding:0px;spacing:14px;
                        Rectangle {vertical-stretch:0;background:AppColors.inset;border-radius:12px;border-width:1px;border-color:AppColors.edge;
                            VerticalBox {padding:12px;spacing:6px;
                                LiquidSwitch {
                                    text:root.tr("AI 守卫（智能审批）",root.english);
                                    checked<=>root.ai-auto-review;
                                    enabled:root.can-interact;
                                    toggled=>{root.ai-set-auto-review(self.checked);}
                                }
                                Text {
                                    text:root.tr("开启后，在「智能审批」模式下遇普通跨目录写入或非破坏性本机命令时先由无工具独立复核；判拒绝或复核异常自动降级为人工审批。",root.english);
                                    font-size:11.5px;color:AppColors.muted;wrap:word-wrap;
                                }
                            }
                        }
                        Rectangle {vertical-stretch:0;background:AppColors.inset;border-radius:12px;border-width:1px;border-color:AppColors.edge;
                            VerticalBox {padding:12px;spacing:7px;
                                HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;
                                    Text {text:root.tr("严格内核沙箱（独立组件）",root.english);font-size:14px;font-weight:AppColors.bold-weight;color:AppColors.ink;vertical-alignment:center;}
                                    Rectangle {background:transparent;horizontal-stretch:1;}
                                    Rectangle {property <length> pad-x:CapsuleMetrics.pad-pure-text(22px);preferred-width:sandbox-badge.preferred-width + self.pad-x * 2;height:22px;border-radius:11px;horizontal-stretch:0;
                                        background:(root.sandbox-ready?AppColors.accent:AppColors.muted).with-alpha(AppColors.dark?0.20:0.12);
                                        sandbox-badge:=Text {x:parent.pad-x;y:CapsuleMetrics.text-y-nudge;width:max(0px,parent.width - parent.pad-x * 2);height:parent.height;text:root.tr(root.sandbox-status,root.english);horizontal-alignment:center;vertical-alignment:center;font-size:11px;color:root.sandbox-ready?(AppColors.dark?#93c5fd:AppColors.accent-ink):AppColors.muted;}
                                    }
                                }
                                LiquidSwitch {
                                    text:root.tr("严格内核沙箱（仅限本机 AI 命令）",root.english);
                                    checked<=>root.sandbox-enabled;
                                    enabled:root.can-interact&&!root.sandbox-busy&&(root.sandbox-ready||root.sandbox-enabled);
                                    toggled=>{root.set-sandbox(self.checked);}
                                }
                                Text {text:root.tr("默认关闭，保持原有行为。开启后，独立组件通过 Windows 受限令牌、Low 完整性和 NTFS ACL 将写入限制在工作区、信任目录和私有临时目录。",root.english);font-size:11.5px;color:AppColors.muted;wrap:word-wrap;}
                                Text {text:root.tr("仅支持 NTFS，不限制读取和联网，不影响手动终端或板端 SSH。",root.english);font-size:11.5px;color:AppColors.muted;wrap:word-wrap;}
                                if root.sandbox-path!="":Text {text:root.sandbox-path;font-size:11px;color:AppColors.muted;overflow:elide;min-width:0px;}
                                if !root.sandbox-ready&&root.sandbox-supported:Text {text:root.tr(root.sandbox-enabled?"组件不可用，本机 AI 命令已阻止。可关闭沙箱或修复组件后刷新。":"请导入可信组件或刷新状态后再启用。",root.english);font-size:11px;color:AppColors.muted;wrap:word-wrap;}
                                HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;
                                    ActionButton {height:30px;text:root.tr("导入组件…",root.english);enabled:root.sandbox-supported&&root.can-interact&&!root.sandbox-busy;clicked=>{root.import-sandbox();}}
                                    if root.sandbox-imported:ActionButton {height:30px;text:root.tr("移除组件",root.english);enabled:root.can-interact&&!root.sandbox-busy;clicked=>{root.remove-sandbox();}}
                                    ActionButton {height:30px;text:root.tr("刷新状态",root.english);enabled:root.sandbox-supported&&root.can-interact&&!root.sandbox-busy;clicked=>{root.refresh-sandbox();}}
                                    Rectangle {horizontal-stretch:1;background:transparent;}
                                }
                            }
                        }
                        Rectangle {height:1px;vertical-stretch:0;background:AppColors.edge;}
                        Text {text:root.tr("自动扫描 PortCanvas 自有目录、~/.gemini/config/skills、~/.agents/skills、~/.claude/skills 与当前工作区技能目录及 AGENTS.md。",root.english);font-size:12px;color:AppColors.muted;wrap:word-wrap;}
                        HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;
                            Text {text:root.tr("技能目录",root.english);font-size:14px;font-weight:AppColors.bold-weight;color:AppColors.ink;vertical-alignment:center;}
                            Rectangle {background:transparent;horizontal-stretch:1;}
                            ActionButton {height:30px;icon:@image-url("icons/folder-add.svg");has-icon:true;text:root.tr("添加技能目录",root.english);enabled:root.can-interact;clicked=>{root.ai-add-skill-directory();}}
                            ActionButton {height:30px;text:root.tr("刷新",root.english);enabled:root.can-interact;clicked=>{root.ai-refresh-skills();}}
                        }
                        Rectangle {vertical-stretch:0;background:AppColors.inset;border-radius:12px;border-width:1px;border-color:AppColors.edge;
                            VerticalBox {padding:10px;spacing:8px;
                                for row in root.ai-skill-dirs: HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;
                                    Text {text:row.label;font-size:12px;color:row.active?AppColors.ink:AppColors.muted;overflow:elide;min-width:0px;vertical-alignment:center;horizontal-stretch:1;}
                                    VerticalLayout {alignment:center;horizontal-stretch:0;
                                        Rectangle {
                                            property <length> pad-x:CapsuleMetrics.pad-pure-text(22px);
                                            preferred-width:dir-badge.preferred-width + self.pad-x * 2;height:22px;border-radius:11px;
                                            background:(row.active?AppColors.accent:AppColors.muted).with-alpha(AppColors.dark?0.20:0.12);
                                            dir-badge:=Text {x:parent.pad-x;y:CapsuleMetrics.text-y-nudge;width:max(0px,parent.width - parent.pad-x * 2);height:parent.height;text:root.tr(row.active?"已启用":"已停用",root.english);font-size:11px;color:row.active?(AppColors.dark?#93c5fd:AppColors.accent-ink):AppColors.muted;horizontal-alignment:center;vertical-alignment:center;}
                                        }
                                    }
                                    ActionButton {height:28px;text:root.tr(row.active?"停用":"启用",root.english);enabled:root.can-interact;clicked=>{root.ai-skill-action(row.path,0,!row.active);}}
                                    if row.removable: ActionButton {height:28px;text:root.tr("移除目录",root.english);enabled:root.can-interact;clicked=>{root.ai-skill-action(row.path,2,false);}}
                                }
                            }
                        }
                        Rectangle {height:1px;vertical-stretch:0;background:AppColors.edge;}
                        HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;
                            Text {text:root.tr("已发现技能",root.english);font-size:14px;font-weight:AppColors.bold-weight;color:AppColors.ink;vertical-alignment:center;}
                            VerticalLayout {alignment:center;horizontal-stretch:0;
                                Rectangle {
                                    property <length> pad-x:CapsuleMetrics.pad-pure-text(22px);
                                    preferred-width:skill-cnt.preferred-width + self.pad-x * 2;height:22px;border-radius:11px;
                                    background:AppColors.soft;
                                    skill-cnt:=Text {x:parent.pad-x;y:CapsuleMetrics.text-y-nudge;width:max(0px,parent.width - parent.pad-x * 2);height:parent.height;text:root.ai-skill-count;font-size:11px;color:AppColors.muted;horizontal-alignment:center;vertical-alignment:center;}
                                }
                            }
                            Rectangle {background:transparent;horizontal-stretch:1;}
                        }
                        if root.ai-skill-count==0: Rectangle {vertical-stretch:0;background:AppColors.inset;border-radius:12px;border-width:1px;border-color:AppColors.edge;
                            VerticalBox {padding:14px;spacing:4px;
                                Text {text:root.tr("暂未发现可用技能，可点击上方「添加技能目录」添加本地 Skill 文件夹。",root.english);font-size:12px;color:AppColors.muted;wrap:word-wrap;}
                            }
                        }
                        if root.ai-skill-count>0: VerticalBox {padding:0px;spacing:10px;
                            for row in root.ai-skill-rows: Rectangle {vertical-stretch:0;background:AppColors.inset;border-radius:12px;border-width:1px;border-color:AppColors.edge;
                                VerticalBox {padding:12px;spacing:6px;
                                    HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;
                                        Text {text:row.label;font-size:13px;font-weight:AppColors.bold-weight;color:row.active?AppColors.ink:AppColors.muted;overflow:elide;min-width:0px;vertical-alignment:center;}
                                        VerticalLayout {alignment:center;horizontal-stretch:0;
                                            Rectangle {
                                                property <length> pad-x:CapsuleMetrics.pad-pure-text(22px);
                                                preferred-width:sk-badge.preferred-width + self.pad-x * 2;height:22px;border-radius:11px;
                                                background:(row.active?AppColors.accent:AppColors.muted).with-alpha(AppColors.dark?0.20:0.12);
                                                sk-badge:=Text {x:parent.pad-x;y:CapsuleMetrics.text-y-nudge;width:max(0px,parent.width - parent.pad-x * 2);height:parent.height;text:root.tr(row.active?"已启用":"已停用",root.english);font-size:11px;color:row.active?(AppColors.dark?#93c5fd:AppColors.accent-ink):AppColors.muted;horizontal-alignment:center;vertical-alignment:center;}
                                            }
                                        }
                                        VerticalLayout {alignment:center;horizontal-stretch:0;
                                            Rectangle {
                                                property <length> pad-x:CapsuleMetrics.pad-pure-text(22px);
                                                preferred-width:inv-badge.preferred-width + self.pad-x * 2;height:22px;border-radius:11px;
                                                background:AppColors.soft;
                                                inv-badge:=Text {
                                                    x:parent.pad-x;y:CapsuleMetrics.text-y-nudge;width:max(0px,parent.width - parent.pad-x * 2);height:parent.height;
                                                    text:root.tr(row.model-invocable
                                                        ? (row.user-invocable ? "模型与手动均可调用" : "仅模型可调用")
                                                        : (row.user-invocable ? "仅手动调用" : "已禁止调用"), root.english);
                                                    font-size:10.5px;color:AppColors.muted;horizontal-alignment:center;vertical-alignment:center;
                                                }
                                            }
                                        }
                                        Rectangle {background:transparent;horizontal-stretch:1;}
                                        ActionButton {height:28px;text:root.tr(row.active?"停用":"启用",root.english);enabled:root.can-interact;clicked=>{root.ai-skill-action(row.path,1,!row.active);}}
                                    }
                                    if row.description!="": Text {text:row.description;font-size:12px;color:AppColors.muted;wrap:word-wrap;}
                                    Text {text:row.path;font-size:10.5px;color:AppColors.muted.with-alpha(0.72);overflow:elide;min-width:0px;}
                                }
                            }
                        }
                    }
                                    if root.settings-section==3:VerticalBox {padding:0px;spacing:16px;
                        VerticalBox {padding-top:12px;padding-bottom:16px;padding-left:0px;padding-right:0px;spacing:12px;vertical-stretch:0;
                            HorizontalBox {padding:0px;Rectangle {background:transparent;horizontal-stretch:1;}Image {source:@image-url("../assets/portcanvas.png");width:76px;height:76px;horizontal-stretch:0;vertical-stretch:0;}Rectangle {background:transparent;horizontal-stretch:1;}}
                            Text {text:"PortCanvas";font-size:24px;font-weight:AppColors.bold-weight;color:AppColors.ink;horizontal-alignment:center;}
                            HorizontalBox {padding:0px;Rectangle {background:transparent;horizontal-stretch:1;}Rectangle {property <length> pad-x:CapsuleMetrics.pad-pure-text(28px);preferred-width:version-label.preferred-width + self.pad-x * 2;height:28px;border-radius:14px;background:AppColors.soft;horizontal-stretch:0;version-label:=Text {x:parent.pad-x;y:CapsuleMetrics.text-y-nudge;width:max(0px,parent.width - parent.pad-x * 2);height:parent.height;text:"v"+root.app-version;font-size:11px;color:AppColors.muted;horizontal-alignment:center;vertical-alignment:center;}}Rectangle {background:transparent;horizontal-stretch:1;}}
                        }
                        Rectangle {height:1px;vertical-stretch:0;background:AppColors.edge;}
                        Text {text:root.tr("GitHub 仓库",root.english);font-size:13px;color:AppColors.ink;}
                        Text {text:"JvKan9Zz/PortCanvas";font-size:12px;color:AppColors.muted;}
                        HorizontalBox {padding:0px;spacing:8px;vertical-stretch:0;
                            ActionButton {text:root.tr("打开仓库",root.english);enabled:root.can-interact;clicked=>{root.system-action("repository");}}
                            ActionButton {text:root.tr(root.update-busy?"取消更新":root.update-phase=="available"?"下载更新":root.update-phase=="ready"?"安装并重启":"检查更新",root.english);primary:root.update-phase=="available"||root.update-phase=="ready";busy:root.update-busy;enabled:root.can-interact&&(root.update-phase!="ready"||!root.file-mutating);clicked=>{root.update-action(root.update-busy?"cancel":root.update-phase=="available"?"download":root.update-phase=="ready"?"install":"check");}}
                            ActionButton {text:root.tr("打开安装目录",root.english);enabled:root.can-interact;clicked=>{root.system-action("directory");}}
                            ActionButton {text:root.tr("反馈问题",root.english);enabled:root.can-interact;clicked=>{root.system-action("export-logs");}}
                            Rectangle {background:transparent;horizontal-stretch:1;}
                        }
                        Text {text:root.update-version!=""?root.tr("发现新版本",root.english)+" v"+root.update-version:root.tr(root.update-phase=="current"?"当前已是最新版本":root.update-phase=="checking"?"正在检查更新…":root.update-phase=="downloading"?"正在下载更新…":root.update-phase=="ready"?"更新已校验，可安装":root.update-phase=="canceled"?"更新已取消。":"",root.english);color:AppColors.muted;font-size:12px;wrap:word-wrap;}
                        if root.update-message!="":Text {text:root.update-message;color:AppColors.danger;wrap:word-wrap;}
                        if root.update-notes!="":Text {text:root.update-notes;color:AppColors.ink;wrap:word-wrap;}
                        if root.update-phase=="downloading":Rectangle {height:4px;vertical-stretch:0;background:AppColors.edge;Rectangle {x:0px;y:0px;width:parent.width*root.update-progress;background:AppColors.accent;animate width {duration:AppColors.motion?160ms:0ms;}}}
                        third-party-entry:=DesktopTool {elastic:false;text:root.tr("第三方组件",root.english);icon:@image-url("icons/chevron-right.svg");icon-angle:root.third-party-open?90deg:0deg;enabled:root.can-interact;clicked=>{root.third-party-open=!root.third-party-open;}}
                        if root.third-party-open:AboutSlint {preferred-height:120px;vertical-stretch:0;}
                    }
                                }
                            }
                        }
                    }
                    settings-close:=DesktopTool {x:parent.width - 68px;y:16px;width:44px;height:44px;show-text:false;label:root.settings-open?root.tr("关闭设置",root.english):"";icon:@image-url("icons/close.svg");enabled:root.settings-open&&root.can-interact;clicked=>{root.settings-open=false;}}
                    FocusScope {width:0px;height:0px;changed has-focus=>{if self.has-focus{settings-general.focus();}}}
                }
            }
        }
        Rectangle {visible:root.quick-open;background:#23345030;TouchArea {}
            quick-panel:=MaterialPanel {x:(parent.width - self.width)/2;y:(parent.height - self.height)/2+(1-root.quick-phase)*10px;width:min(440px,parent.width - 64px);height:quick-view.preferred-height;border-radius:24px;glass-slot:2;active:root.use-material-frame;strength:128;solid:root.material-solid||(!root.inline-glass&&!root.native-material);
                FocusScope {enabled:root.quick-open&&root.dialog-kind==0;key-pressed(event)=>{if ContextMenu.handle-key(event.text){return accept;}if event.text==Key.Escape{root.quick-cancel();return accept;}return reject;}
                    quick-view:=QuickConnect {english:root.english;busy:root.busy;enabled:root.dialog-kind==0;key-auth:root.auth==1;target:root.host+":"+root.port;error:root.error;name<=>root.device-name;username<=>root.username;password<=>root.password;remember<=>root.remember;tr(s,e)=>{return root.tr(s,e);}submit=>{root.quick-submit();}cancel=>{root.quick-cancel();}}
                }
            }
        }
        Rectangle {
            visible:root.painted-dialog!=0;
            background:root.painted-dialog==14?transparent:#00000048;
            TouchArea {clicked=>{if root.painted-dialog==14{root.bg-picker-response(false);}}}
            modal-panel:=MaterialPanel {glass-slot:2;surface-dark:root.inline-glass?root.dialog-on-dark:AppColors.dark;material:root.material-dialog;active:root.use-material-frame;strength:128;solid:root.material-solid;
                width:root.painted-dialog==14?286px:root.painted-dialog==8?min(800px,root.width - 64px):min(root.width - 64px,640px);height:root.painted-dialog==8?min(560px,root.height - 64px):root.painted-dialog==14?picker-view.preferred-height:panel.preferred-height;
                x:root.painted-dialog==14?min(root.width - self.width - 16px,max(16px,root.color-anchor-x)):(root.width - self.width)/2;y:root.painted-dialog==14?min(root.height - self.height - 16px,max(16px,root.color-anchor-y>self.height+16px?root.color-anchor-y - self.height - 8px:root.color-anchor-y+38px)):(root.height - self.height)/2+(1-root.dialog-phase)*6px;
                background:transparent;border-radius:root.painted-dialog==14?14px:24px;
                border-width:root.inline-glass&&!root.material-solid?0px:1px;border-color:AppColors.edge;
                modal-focus:=FocusScope {enabled:root.dialog-kind!=0;
                    FocusScope {width:0px;height:0px;enabled:root.painted-dialog!=8&&root.painted-dialog!=14;changed has-focus=>{if self.has-focus{confirm-response.focus();}}}
                    key-pressed(event)=>{if ContextMenu.handle-key(event.text){return accept;}if root.painted-dialog==14{if event.text==Key.Escape{root.bg-picker-response(false);return accept;}return reject;}if root.painted-dialog==8{if event.text==Key.Escape{root.bg-crop-response(false);return accept;}return reject;}if event.text==Key.Escape{root.respond(false);return accept;}return reject;}
                    picker-view:=ColorPicker {visible:root.painted-dialog==14;english:root.english;surface-dark:root.inline-glass?root.dialog-on-dark:AppColors.dark;selected-color:root.bg-picker-color;hue-color:root.bg-picker-hue-color;hue:root.bg-picker-hue;saturation:root.bg-picker-saturation;brightness:root.bg-picker-brightness;
                        red:root.bg-picker-red;green:root.bg-picker-green;blue:root.bg-picker-blue;hex<=>root.bg-picker-hex;error:root.bg-picker-error;
                        tr(s,e)=>{return root.tr(s,e);}change(h,s,v)=>{root.bg-picker-change(h,s,v);}rgb(r,g,b)=>{root.bg-picker-rgb(r,g,b);}hex-edited(value)=>{root.bg-picker-hex-edited(value);}response(value)=>{root.bg-picker-response(value);}
                    }
                    crop-view:=BackgroundCropView {visible:root.painted-dialog==8;english:root.english;busy:root.bg-busy;frame:root.bg-preview;
                        source-width:root.bg-preview-width;source-height:root.bg-preview-height;crop-x:root.bg-crop-x;crop-y:root.bg-crop-y;crop-width:root.bg-crop-width;crop-height:root.bg-crop-height;error:root.bg-error;
                        tr(s,e)=>{return root.tr(s,e);}response(v)=>{root.bg-crop-response(v);}reset=>{root.bg-crop-reset();}gesture(k,x,y)=>{root.bg-crop-gesture(k,x,y);}arrow(x,y,r)=>{root.bg-crop-arrow(x,y,r);}
                    }
                    panel:=VerticalBox {visible:root.painted-dialog!=8&&root.painted-dialog!=14;width:parent.width;height:self.preferred-height;padding:24px;spacing:root.painted-dialog==16?0px:12px;
                        Text {text:root.tr(root.dialog-title,root.english);font-size:20px;font-weight:AppColors.bold-weight;color:AppColors.ink;vertical-stretch:0;}
                        if root.dialog-message!=""||root.migration-executing||root.system-executing:Text {text:root.migration-executing?root.tr("正在迁移资料…",root.english):root.system-executing?root.tr("正在提交重启请求…",root.english):root.dialog-message;wrap:word-wrap;color:AppColors.ink;vertical-stretch:0;min-height:24px;}
                        folder-name:=LineEdit {preferred-height:root.painted-dialog==15?42px:0px;min-height:0px;visible:root.painted-dialog==15;label:root.tr("文件夹名称",root.english);text<=>root.file-folder-name;enabled:root.dialog-kind==15&&!root.file-mutating;accepted=>{root.respond(true);}}
                        Rectangle {height:root.painted-dialog==16?program-fields.preferred-height:0px;vertical-stretch:0;visible:root.painted-dialog==16;clip:true;background:transparent;
                            program-fields:=VerticalBox {width:parent.width;height:self.preferred-height;padding:0px;padding-top:16px;spacing:16px;
                                VerticalBox {padding:0px;spacing:6px;vertical-stretch:0;
                                    Text {text:root.tr("板端程序路径",root.english);font-size:12px;color:AppColors.ink;vertical-stretch:0;}
                                    LineEdit {text<=>root.program-path;label:root.tr("板端程序路径",root.english);placeholder-text:"/home/bcsh/.../main.py";}
                                }
                                VerticalBox {padding:0px;spacing:6px;vertical-stretch:0;
                                    Text {text:root.tr("运行目录",root.english);font-size:12px;color:AppColors.ink;vertical-stretch:0;}
                                    LineEdit {text<=>root.program-directory;label:root.tr("运行目录",root.english);placeholder-text:root.tr("留空使用程序所在目录",root.english);}
                                }
                                VerticalBox {padding:0px;spacing:6px;vertical-stretch:0;
                                    Text {text:root.tr("运行方式",root.english);font-size:12px;color:AppColors.ink;vertical-stretch:0;}
                                    HorizontalBox {padding:0px;spacing:16px;height:36px;
                                        ComboBox {width:220px;horizontal-stretch:0;model:[root.tr("自动识别",root.english),"Python 3","Shell",root.tr("可执行文件",root.english)];current-index<=>root.program-mode;}
                                        CheckBox {text:root.tr("使用 sudo 运行",root.english);checked<=>root.program-sudo;}
                                        Rectangle {background:transparent;horizontal-stretch:1;}
                                    }
                                }
                                if root.program-error!="":Text {text:root.tr(root.program-error,root.english);color:AppColors.danger;wrap:word-wrap;vertical-stretch:0;}
                            }
                        }
                        if root.painted-dialog==19:VerticalBox {padding:0px;spacing:10px;vertical-stretch:0;
                            Rectangle {
                                height:64px;border-radius:12px;border-width:1px;border-color:AppColors.accent.with-alpha(0.35);background:upload-opt-1.has-hover?AppColors.soft:AppColors.field;
                                HorizontalBox {padding-left:14px;padding-right:14px;padding-top:0px;padding-bottom:0px;spacing:12px;
                                    VerticalLayout {alignment:center;horizontal-stretch:0;
                                        Rectangle {width:36px;height:36px;border-radius:10px;background:AppColors.accent.with-alpha(0.14);
                                            Image {x:9px;y:9px;width:18px;height:18px;source:@image-url("icons/upload.svg");colorize:AppColors.accent;}
                                        }
                                    }
                                    VerticalBox {padding:0px;spacing:2px;alignment:center;horizontal-stretch:1;
                                        Text {text:root.tr("导入本地插件",root.english);font-size:13px;font-weight:AppColors.bold-weight;color:AppColors.ink;}
                                        Text {text:root.tr("选择本地 .pcplugin 安装包并核对权限后安装",root.english);font-size:11px;color:AppColors.muted;overflow:elide;}
                                    }
                                    VerticalLayout {alignment:center;horizontal-stretch:0;
                                        Image {width:16px;height:16px;source:@image-url("icons/chevron-right.svg");colorize:AppColors.muted;}
                                    }
                                }
                                upload-opt-1:=TouchArea {accessible-role:button;accessible-label:root.tr("导入本地插件",root.english);clicked=>{root.plugin-upload-choice(0);}}
                            }
                            Rectangle {
                                height:64px;border-radius:12px;border-width:1px;border-color:AppColors.edge;background:upload-opt-2.has-hover?AppColors.soft:AppColors.field;
                                HorizontalBox {padding-left:14px;padding-right:14px;padding-top:0px;padding-bottom:0px;spacing:12px;
                                    VerticalLayout {alignment:center;horizontal-stretch:0;
                                        Rectangle {width:36px;height:36px;border-radius:10px;background:AppColors.soft;
                                            Image {x:9px;y:9px;width:18px;height:18px;source:@image-url("icons/download.svg");colorize:AppColors.accent;}
                                        }
                                    }
                                    VerticalBox {padding:0px;spacing:2px;alignment:center;horizontal-stretch:1;
                                        Text {text:root.tr("下载插件开发规范文档",root.english);font-size:13px;font-weight:AppColors.bold-weight;color:AppColors.ink;}
                                        Text {text:root.tr("保存 declarative-v1 与 pc-worker-v1 开发规范（Markdown）",root.english);font-size:11px;color:AppColors.muted;overflow:elide;}
                                    }
                                    VerticalLayout {alignment:center;horizontal-stretch:0;
                                        Image {width:16px;height:16px;source:@image-url("icons/chevron-right.svg");colorize:AppColors.muted;}
                                    }
                                }
                                upload-opt-2:=TouchArea {accessible-role:button;accessible-label:root.tr("下载插件开发规范文档",root.english);clicked=>{root.plugin-upload-choice(1);}}
                            }
                        }
                        if root.painted-dialog==15&&root.file-error!="":Text {text:root.file-error;color:AppColors.danger;wrap:word-wrap;}
                        HorizontalBox {padding:0px;padding-top:root.painted-dialog==16?20px:0px;spacing:root.painted-dialog==19||root.painted-dialog==21?0px:8px;
                            Rectangle {background:transparent;horizontal-stretch:1;}
                            cancel-response:=ActionButton {enabled:!root.system-executing&&!root.migration-executing&&!(root.painted-dialog==15&&root.file-mutating);text:root.painted-dialog==22?(root.english?"Close":"关闭"):root.tr(root.painted-dialog==21?"知道了":root.painted-dialog==12?"保持当前":"取消",root.english);primary:root.painted-dialog==21;clicked=>{root.respond(false);}}
                            Rectangle {visible:root.painted-dialog!=19&&root.painted-dialog!=21;width:root.painted-dialog==19||root.painted-dialog==21?0px:confirm-response.preferred-width;height:confirm-response.height;horizontal-stretch:0;clip:true;background:transparent;
                                confirm-response:=ActionButton {busy:root.painted-dialog==15&&root.file-mutating;enabled:!root.system-executing&&!root.migration-executing&&(root.painted-dialog!=16||(root.terminal-phase=="connected"&&!root.terminal-sending))&&(root.painted-dialog!=15||(!root.file-mutating&&root.file-folder-name!=""));text:root.tr(root.painted-dialog==23?"坚持开放":root.painted-dialog==22?"重新连接":root.painted-dialog==20?"确认安装":root.painted-dialog==18?"确认卸载":root.painted-dialog==17?"退出":root.painted-dialog==16?"保存并运行":root.painted-dialog==15?"创建":root.painted-dialog==13?"安装并重启":root.painted-dialog==12?(root.material-suggestion-target==1?"切换到均衡":"切换到轻量"):root.painted-dialog==2?"信任并连接":root.painted-dialog==3?"清理所选":(root.painted-dialog==4||root.painted-dialog==9)?"确认重启":root.painted-dialog==5?"确认关闭":root.painted-dialog==6?"确认覆盖":root.painted-dialog==7?"确认删除":root.painted-dialog==10?"确认导入":root.painted-dialog==11?"确认恢复":"确认移除",root.english);primary:root.painted-dialog==22||root.painted-dialog==20||root.painted-dialog==16||root.painted-dialog==15||root.painted-dialog==2||root.painted-dialog==8||root.painted-dialog==10||root.painted-dialog==13;danger:root.painted-dialog==23||root.painted-dialog==3||root.painted-dialog==4||root.painted-dialog==5||root.painted-dialog==6||root.painted-dialog==7||root.painted-dialog==9||root.painted-dialog==11||root.painted-dialog==18;clicked=>{root.respond(true);}}
                            }
                            FocusScope {width:0px;height:0px;enabled:root.painted-dialog!=8&&root.painted-dialog!=14;changed has-focus=>{if self.has-focus{cancel-response.focus();}}}
                        }
                    }
                }
            }
        }
        toast-measure:=Text {visible:false;text:root.toast-message;font-size:13px;}
        Rectangle {
            property <length> dot-pad:CapsuleMetrics.pad-dot(42px, 6px);
            property <length> trail-pad:CapsuleMetrics.pad-text(42px);
            property <length> dot-gap:CapsuleMetrics.gap(42px);
            visible:root.toast-open||root.toast-phase>0;
            x:root.width - self.width - 30px;
            y:root.height - self.height - 28px+(1-root.toast-phase)*10px;
            width:clamp(toast-measure.preferred-width + self.dot-pad + 6px + self.dot-gap + self.trail-pad, 148px, min(440px, root.width - 160px));
            height:toast-text.preferred-height+24px;
            transform-origin:{x:self.width/2,y:self.height/2};
            transform-scale:AppColors.motion?(0.92 + 0.08 * root.toast-phase):1.0;
            opacity:root.toast-phase;
            background:root.inline-glass&&!AppColors.high-contrast?(root.settings-on-dark?#070dc901:#070d4901):(AppColors.high-contrast?Palette.background:AppColors.dark?#252931f2:#fffffff2);
            border-radius:min(22px, self.height/2);
            border-width:root.inline-glass&&!AppColors.high-contrast?0px:1px;
            border-color:AppColors.high-contrast?Palette.border:AppColors.dark?#ffffff24:#536d8b28;
            drop-shadow-offset-y:8px;
            drop-shadow-blur:24px;
            drop-shadow-color:root.inline-glass&&!AppColors.high-contrast?transparent:AppColors.shadow-l3-color;
            Rectangle {x:parent.dot-pad;y:(parent.height - 6px)/2;width:6px;height:6px;border-radius:3px;background:AppColors.accent;}
            toast-text:=Text {x:parent.dot-pad + 6px + parent.dot-gap;y:12px + CapsuleMetrics.text-y-nudge;width:max(0px,parent.width - parent.dot-pad - 6px - parent.dot-gap - parent.trail-pad);text:root.toast-message;color:root.inline-glass&&!AppColors.high-contrast?(root.settings-on-dark?#f2f5fa:rgb(11,18,32)):AppColors.ink;font-size:13px;wrap:word-wrap;}
            TouchArea {}
        }

        select-host:=SelectPopupHost {x:0px;y:0px;width:parent.width;height:parent.height;surface-dark:root.inline-glass?root.popup-on-dark:AppColors.dark;state-changed(open)=>{ToolHint.clear();root.select-popup-state(open);}}
        context-menu-host:=ContextMenuHost {x:0px;y:0px;width:parent.width;height:parent.height;surface-dark:root.inline-glass?root.popup-on-dark:AppColors.dark;page:root.page;settings-open:root.settings-open;dialog-kind:root.dialog-kind;hidden:root.native-hidden;}
        tool-hint-host:=ToolHintHost {width:parent.width;height:parent.height;surface-dark:root.inline-glass?root.popup-on-dark:AppColors.dark;page:root.page;settings-open:root.settings-open;dialog-kind:root.dialog-kind;hidden:root.native-hidden;}

    }
}
