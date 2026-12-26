use crate::{Action, Control, Group, Settings, duplicates, file_operations, logging, scanner};
use eframe::egui::*;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::Ordering::Relaxed,
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};

const PURPLE: Color32 = Color32::from_rgb(125, 68, 226);
const NAV: [&str; 6] = [
    "Сканирование",
    "Результаты",
    "Исключения",
    "Настройки",
    "Журнал",
    "О программе",
];
const MODES: [&str; 3] = ["Экономичный", "Сбалансированный", "Максимальный"];
const FILTER: [&str; 5] = [
    "Все файлы",
    "Изображения",
    "Видео",
    "Документы",
    "Защищённые",
];
const SORT: [&str; 4] = ["По размеру", "По имени", "По экономии", "По количеству"];
const TOP: usize = usize::MAX;
fn rgb(n: u32) -> Color32 {
    Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}
fn accent(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode {
        rgb(0xb69aff)
    } else {
        rgb(0x6534c5)
    }
}
fn panel(ui: &Ui) -> Color32 {
    ui.visuals().faint_bg_color
}
fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}
fn title(s: impl Into<String>, size: f32) -> RichText {
    RichText::new(s).font(bold(size))
}
fn human(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["Б", "КБ", "МБ", "ГБ", "ТБ", "ПБ", "ЭБ"] {
        if v < 1024. {
            return if unit == "Б" {
                format!("{n} Б")
            } else {
                format!("{v:.1} {unit}").replace('.', ",")
            };
        }
        v /= 1024.;
    }
    unreachable!()
}
fn count(n: u64) -> String {
    let mut t = n.to_string();
    for i in (1..t.len()).rev().step_by(3) {
        if i > 2 {
            t.insert(i - 2, ' ')
        }
    }
    t
}
fn duration(t: f32) -> String {
    let s = t as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}
fn date(t: u64) -> String {
    chrono::DateTime::from_timestamp((t / 10_000_000) as i64 - 11644473600, 0)
        .map(|x| {
            x.with_timezone(&chrono::Local)
                .format("%d.%m.%Y %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}
fn path(p: &Path) -> String {
    p.to_string_lossy().trim_start_matches(r"\\?\").to_string()
}
fn name(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
fn category(p: &Path) -> usize {
    match p
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" => 1,
        "mp4" | "avi" | "mkv" | "mov" | "webm" | "wmv" => 2,
        "doc" | "docx" | "txt" | "rtf" | "pdf" | "xlsx" | "xls" | "ods" | "odt" | "pptx"
        | "csv" => 3,
        _ => 0,
    }
}
fn primary(ui: &mut Ui, label: &str) -> Response {
    ui.add(
        Button::new(title(label, 14.).color(Color32::WHITE))
            .fill(PURPLE)
            .min_size(vec2(0., 34.)),
    )
}
fn card(ui: &Ui) -> Frame {
    Frame::new()
        .fill(panel(ui))
        .corner_radius(10)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .inner_margin(14)
}
fn combo(ui: &mut Ui, id: &str, index: &mut usize, names: &[&str]) -> bool {
    let old = *index;
    ComboBox::from_id_salt(id)
        .selected_text(names[*index])
        .width(131.)
        .show_ui(ui, |ui| {
            for (i, s) in names.iter().enumerate() {
                ui.selectable_value(index, i, *s);
            }
        });
    old != *index
}
fn icon(p: &Painter, c: Pos2, i: usize, color: Color32) {
    let st = Stroke::new(1.7_f32, color);
    let at = |x, y| c + vec2(x, y);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(
            pts.iter().map(|&(x, y)| at(x, y)).collect(),
            st,
        ));
    };
    match i {
        0 => {
            p.circle_stroke(at(-2., -2.), 6.5, st);
            line(&[(3., 3.), (9., 9.)]);
        }
        1 => {
            line(&[(-10., -4.), (0., -9.), (10., -4.), (0., 1.), (-10., -4.)]);
            for y in [0., 4.] {
                line(&[(-10., y), (0., y + 5.), (10., y)]);
            }
        }
        2 => line(&[
            (-9., 7.),
            (-9., -7.),
            (-3., -7.),
            (0., -4.),
            (9., -4.),
            (9., 7.),
            (-9., 7.),
        ]),
        3 => {
            for (y, x) in [(-6., -3.), (0., 4.), (6., -2.)] {
                line(&[(-9., y), (x - 2., y)]);
                line(&[(x + 2., y), (9., y)]);
                p.circle_stroke(at(x, y), 2., st);
            }
        }
        4 => {
            line(&[
                (-7., -9.),
                (3., -9.),
                (7., -5.),
                (7., 9.),
                (-7., 9.),
                (-7., -9.),
            ]);
            for y in [-3., 1., 5.] {
                line(&[(-4., y), (4., y)]);
            }
        }
        5 => {
            p.circle_stroke(c, 9., st);
            line(&[(0., -1.), (0., 5.)]);
            p.circle_filled(at(0., -4.), 1., color);
        }
        6 => {
            for offset in [-3., 3.] {
                p.rect_stroke(
                    Rect::from_center_size(at(offset, offset), Vec2::splat(18.)),
                    4,
                    Stroke::new(3_f32, color),
                    StrokeKind::Inside,
                );
            }
        }
        7 => {
            p.circle_stroke(c, 9., st);
            line(&[(0., -6.), (0., 0.), (4., 2.)]);
        }
        _ => {
            line(&[
                (-8., -6.),
                (-8., 5.),
                (0., 9.),
                (8., 5.),
                (8., -6.),
                (0., -9.),
                (-8., -6.),
                (0., -2.),
                (8., -6.),
            ]);
            line(&[(0., -2.), (0., 9.)]);
        }
    }
}
type Groups = Arc<Vec<Group>>;
#[derive(Default)]
struct Selection {
    paths: HashSet<PathBuf>,
    sizes: HashMap<usize, usize>,
    bytes: u64,
}
impl Selection {
    fn set(&mut self, i: usize, g: &Group, j: usize, yes: bool) {
        let e = &g.files[j];
        if yes {
            let n = self.sizes.entry(i).or_default();
            if !e.protected && *n + 1 < g.files.len() && self.paths.insert(e.path.clone()) {
                *n += 1;
                self.bytes += e.size
            }
        } else if self.paths.remove(&e.path) {
            *self.sizes.entry(i).or_default() -= 1;
            self.bytes -= e.size
        }
    }
    fn select_group(&mut self, i: usize, g: &Group, how: usize, priority: &Path) {
        let pref = PathBuf::from(path(priority).to_lowercase());
        let keeper = g
            .files
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| {
                let keep = !priority.as_os_str().is_empty()
                    && Path::new(&path(&e.path).to_lowercase()).starts_with(&pref);
                (
                    !keep,
                    !e.protected,
                    match how {
                        1 => u64::MAX - e.modified,
                        2 => e.modified,
                        _ => 0,
                    },
                )
            })
            .map(|(j, _)| j);
        if let Some(k) = keeper {
            self.set(i, g, k, false);
        }
        for j in 0..g.files.len() {
            self.set(i, g, j, Some(j) != keeper)
        }
    }
}
struct View {
    rows: Vec<(usize, usize)>,
    groups: usize,
}
fn view(
    groups: &[Group],
    q: String,
    filter: usize,
    sort: usize,
    collapsed: HashSet<usize>,
) -> View {
    let q = q.trim().to_lowercase();
    let mut ids: Vec<_> = groups
        .iter()
        .enumerate()
        .filter(|(_, g)| {
            g.files.iter().any(|e| {
                (filter == 0 || (filter == 4 && e.protected) || category(&e.path) == filter)
                    && (q.is_empty() || path(&e.path).to_lowercase().contains(&q))
            })
        })
        .map(|(i, _)| i)
        .collect();
    if sort == 1 {
        ids.sort_by_cached_key(|&i| name(&groups[i].files[0].path).to_lowercase())
    } else {
        ids.sort_unstable_by_key(|&i| {
            let f = &groups[i].files;
            let key = match sort {
                2 => f[0].size.saturating_mul((f.len() - 1) as u64),
                3 => f.len() as u64,
                _ => f[0].size,
            };
            (std::cmp::Reverse(key), i)
        })
    }
    let mut v = View {
        rows: Vec::new(),
        groups: ids.len(),
    };
    for i in ids {
        v.rows.push((i, TOP));
        if !collapsed.contains(&i) {
            v.rows.extend((0..groups[i].files.len()).map(|j| (i, j)))
        }
    }
    v
}
fn explorer() -> std::process::Command {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::process::Command::new(PathBuf::from(root).join("explorer.exe"))
}
fn thumbnail(e: &crate::Entry) -> anyhow::Result<ColorImage> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
    let f = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&e.path)?;
    anyhow::ensure!(
        crate::security::from_file(&f, &e.path)? == *e,
        "Файл изменился после поиска"
    );
    anyhow::ensure!(
        f.metadata()?.len() <= 64 * 1024 * 1024,
        "Изображение больше 64 МБ"
    );
    let mut reader = image::ImageReader::new(std::io::BufReader::new(f)).with_guessed_format()?;
    let mut lim = image::Limits::default();
    lim.max_image_width = Some(10000);
    lim.max_image_height = Some(10000);
    lim.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(lim);
    let im = reader.decode()?.thumbnail(600, 400).into_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied(
        [im.width() as usize, im.height() as usize],
        im.as_raw(),
    ))
}
enum Event {
    Scan(anyhow::Result<Vec<Group>>),
    View(View),
    Pick(Selection),
    Op(anyhow::Result<usize>),
    Export(anyhow::Result<()>),
    Preview(PathBuf, anyhow::Result<ColorImage>),
}
pub struct App {
    s: Settings,
    page: usize,
    drives: Vec<PathBuf>,
    ext: String,
    log: String,
    notice: String,
    ctrl: Arc<Control>,
    start: Instant,
    elapsed: f32,
    scan: bool,
    working: bool,
    finished: bool,
    groups: Groups,
    selection: Selection,
    query: String,
    filter: usize,
    sort: usize,
    view: View,
    building: bool,
    refresh: bool,
    collapsed: HashSet<usize>,
    focus: Option<(usize, usize)>,
    tex: Option<TextureHandle>,
    preview_info: String,
    loading: bool,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ask: Option<Action>,
    irreversible: bool,
    launch: Option<PathBuf>,
}
impl App {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut s = Settings::load();
        s.mode = s.mode.min(2);
        Self {
            ext: s.extensions.join(", "),
            s,
            page: 0,
            drives: scanner::drives(),
            log: String::new(),
            notice: String::new(),
            ctrl: Arc::default(),
            start: Instant::now(),
            elapsed: 0.,
            scan: false,
            working: false,
            finished: false,
            groups: Arc::default(),
            selection: Selection::default(),
            query: String::new(),
            filter: 0,
            sort: 0,
            view: View {
                rows: Vec::new(),
                groups: 0,
            },
            building: false,
            refresh: false,
            collapsed: HashSet::new(),
            focus: None,
            tex: None,
            preview_info: String::new(),
            loading: false,
            tx,
            rx,
            ask: None,
            irreversible: false,
            launch: None,
        }
    }
    fn save(&mut self) {
        self.s.extensions = self
            .ext
            .split([',', ';', ' '])
            .map(|s| {
                s.trim()
                    .trim_start_matches("*.")
                    .trim_start_matches('.')
                    .to_lowercase()
            })
            .filter(|s| !s.is_empty())
            .collect();
        if let Err(e) = self.s.save() {
            self.notice = format!("Настройки не сохранены. {e}")
        }
    }
    fn clear(&mut self) {
        self.refresh = self.building;
        self.groups = Arc::default();
        self.focus = None;
        self.tex = None;
        self.selection = Selection::default();
        self.view = View {
            rows: Vec::new(),
            groups: 0,
        };
        self.collapsed.clear();
        self.query.clear();
        self.filter = 0;
        self.finished = false;
        self.ctrl = Arc::default();
        self.elapsed = 0.;
    }
    fn start_scan(&mut self) {
        if self.s.min > self.s.max {
            self.notice = "Проверьте диапазон размеров в исключениях".into();
            return;
        }
        self.notice.clear();
        self.save();
        self.clear();
        self.page = 0;
        self.start = Instant::now();
        self.scan = true;
        let (s, c, tx) = (self.s.clone(), self.ctrl.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let result =
                std::panic::catch_unwind(|| duplicates::scan(s, c, crate::data().join("cache.db")))
                    .unwrap_or_else(|_| {
                        Err(anyhow::anyhow!("Поток сканирования завершён аварийно"))
                    });
            let _ = tx.send(Event::Scan(result));
        });
    }

    fn issue(&mut self, err: impl std::fmt::Display) {
        self.notice = err.to_string();
        logging::log(&self.notice)
    }
    fn preview(&mut self) {
        if self.loading {
            return;
        }
        self.preview_info.clear();
        self.tex = None;
        if let Some((i, j)) = self.focus {
            let e = self.groups[i].files[j].clone();
            if category(&e.path) == 1 {
                let tx = self.tx.clone();
                self.loading = true;
                std::thread::spawn(move || {
                    let im = thumbnail(&e);
                    let _ = tx.send(Event::Preview(e.path, im));
                });
            }
        }
    }
    fn events(&mut self, ctx: &Context) {
        if self.scan {
            self.elapsed = self.start.elapsed().as_secs_f32();
        }
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Scan(result) => {
                    self.scan = false;
                    if self.ctrl.stop.load(Relaxed) {
                        self.notice = "Сканирование остановлено".into();
                    } else {
                        match result {
                            Ok(g) => {
                                self.finished = true;
                                self.groups = Arc::new(g);
                                self.refresh = true;
                            }
                            Err(e) => self.issue(format!("Ошибка сканирования. {e:#}")),
                        }
                    }
                }
                Event::View(v) => {
                    self.building = false;
                    if !self.refresh {
                        self.view = v;
                        self.focus = self.view.rows.iter().find(|(_, j)| *j != TOP).copied();
                        self.preview();
                    }
                }
                Event::Pick(p) => {
                    self.working = false;
                    self.selection = p;
                }
                Event::Op(r) => {
                    self.working = false;
                    self.clear();
                    self.page = 0;
                    match r {
                        Ok(n) => {
                            self.notice = format!(
                                "Обработано файлов: {n}. Подробности в журнале. Обновите результаты повторным поиском."
                            )
                        }
                        Err(e) => self.issue(format!(
                            "Операция прервана. {e:#}. Проверьте журнал и повторите поиск."
                        )),
                    }
                }
                Event::Export(r) => {
                    self.working = false;
                    match r {
                        Ok(()) => self.notice = "Экспорт завершён".into(),
                        Err(e) => self.issue(format!("Ошибка экспорта. {e:#}")),
                    }
                }
                Event::Preview(p, r) => {
                    self.loading = false;
                    if self
                        .focus
                        .is_some_and(|(i, j)| self.groups[i].files[j].path == p)
                    {
                        match r {
                            Ok(im) => {
                                self.tex =
                                    Some(ctx.load_texture("image", im, TextureOptions::LINEAR))
                            }
                            Err(e) => self.preview_info = format!("Просмотр недоступен. {e}"),
                        }
                    } else {
                        self.preview()
                    }
                }
            }
        }
        if self.refresh && !self.building {
            self.refresh = false;
            self.building = true;
            let (g, q, f, s, c, tx) = (
                self.groups.clone(),
                self.query.clone(),
                self.filter,
                self.sort,
                self.collapsed.clone(),
                self.tx.clone(),
            );
            std::thread::spawn(move || {
                let _ = tx.send(Event::View(view(&g, q, f, s, c)));
            });
        }
        if self.working || self.scan || self.loading || self.building {
            ctx.request_repaint_after(Duration::from_millis(100))
        }
    }
    fn theme(&self, ctx: &Context) {
        let dark = self.s.dark;
        let mut v = if dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        let (bg, card, text, button, line) = if dark {
            (0x0d0e17, 0x191a27, 0xf5f4fd, 0x242536, 0x333448)
        } else {
            (0xf4f5fb, 0xffffff, 0x1d1b32, 0xf0f0fa, 0xdedff0)
        };
        v.panel_fill = rgb(bg);
        v.window_fill = rgb(card);
        v.faint_bg_color = rgb(card);
        v.override_text_color = Some(rgb(text));
        v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, rgb(line));
        v.widgets.inactive.weak_bg_fill = rgb(button);
        v.widgets.inactive.bg_fill = rgb(button);
        v.widgets.inactive.bg_stroke = Stroke::new(1_f32, rgb(line));
        v.widgets.hovered.bg_stroke = Stroke::new(1_f32, rgb(0x996cfa));
        v.widgets.active.bg_stroke = Stroke::new(1_f32, PURPLE);
        v.selection.bg_fill = if dark { rgb(0x493177) } else { rgb(0xe4dbff) };
        v.selection.stroke = Stroke::new(1.7_f32, if dark { Color32::WHITE } else { PURPLE });
        for w in [
            &mut v.widgets.hovered,
            &mut v.widgets.inactive,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = 6.into()
        }
        ctx.style_mut(|s| {
            s.visuals = v;
            s.spacing.item_spacing = vec2(8., 7.);
            s.spacing.button_padding = vec2(11., 5.);
            s.spacing.interact_size.y = 30.;
            for t in [TextStyle::Body, TextStyle::Button] {
                s.text_styles.insert(t, FontId::proportional(14.));
            }
        });
    }
    fn nav(&mut self, ctx: &Context) {
        let wide = ctx.screen_rect().width() > 1140.;
        let w = if wide { 200. } else { 60. };
        SidePanel::left("nav")
            .exact_width(w)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(ctx.style().visuals.faint_bg_color)
                    .inner_margin(10),
            )
            .show(ctx, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(w - 20., 62.), Sense::hover());
                icon(ui.painter(), r.left_center() + vec2(20., 0.), 6, accent(ui));
                if wide {
                    ui.painter().text(
                        r.left_center() + vec2(45., -1.),
                        Align2::LEFT_CENTER,
                        "Дубль",
                        bold(25.),
                        ui.visuals().text_color(),
                    );
                }
                ui.add_space(10.);
                for (i, &label) in NAV.iter().enumerate() {
                    let (r, b) = ui.allocate_exact_size(vec2(w - 20., 42.), Sense::click());
                    let b = b
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(label);
                    let on = self.page == i;
                    if on || b.hovered() {
                        ui.painter().rect_filled(
                            r,
                            8,
                            if on {
                                ui.visuals().selection.bg_fill
                            } else {
                                ui.visuals().widgets.inactive.bg_fill
                            },
                        );
                    }
                    let c = if on {
                        accent(ui)
                    } else {
                        ui.visuals().text_color()
                    };
                    icon(ui.painter(), r.left_center() + vec2(20., 0.), i, c);
                    if wide {
                        ui.painter().text(
                            r.left_center() + vec2(40., 0.),
                            Align2::LEFT_CENTER,
                            label,
                            if on {
                                bold(15.)
                            } else {
                                FontId::proportional(15.)
                            },
                            ui.visuals().text_color(),
                        );
                    }
                    if b.clicked() {
                        self.page = i;
                        if i == 4 {
                            self.log = logging::tail();
                        }
                    }
                }
                ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                    if wide {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.s.dark, false, "Светлая");
                            ui.selectable_value(&mut self.s.dark, true, "Тёмная");
                        });
                    } else if ui
                        .button(if self.s.dark { "☀" } else { "☽" })
                        .on_hover_text("Сменить тему")
                        .clicked()
                    {
                        self.s.dark = !self.s.dark;
                    }
                    if self.scan
                        && self.page != 0
                        && ui.button("...").on_hover_text("К сканированию").clicked()
                    {
                        self.page = 0
                    }
                });
            });
    }
    fn dashboard(&mut self, ui: &mut Ui) {
        let pr = self
            .ctrl
            .progress
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let fract = if self.finished {
            1.
        } else {
            pr.fraction.clamp(0., 1.)
        };
        let paused = self.ctrl.pause.load(Relaxed);
        let stopped = self.ctrl.stop.load(Relaxed);
        let width = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(width, 132.), Sense::hover());
        let p = ui.painter();
        let c = r.left_center() + vec2(65., 0.);
        let track = if self.s.dark {
            rgb(0x34304a)
        } else {
            rgb(0xdcd9f1)
        };
        p.circle_stroke(c, 58., Stroke::new(11_f32, track));
        let unknown = self.scan && fract == 0.;
        let t = if unknown && !paused {
            self.elapsed * 2.7
        } else {
            0.
        };
        let extent = if unknown { 0.21 } else { fract };
        if extent > 0. {
            let pts: Vec<_> = (0..=120)
                .map(|i| {
                    c + Vec2::angled(t + (extent * i as f32 / 120. - 0.25) * std::f32::consts::TAU)
                        * 58.
                })
                .collect();
            let color = accent(ui);
            p.circle_filled(pts[0], 5.5, color);
            p.circle_filled(pts[120], 5.5, color);
            p.add(Shape::line(pts, Stroke::new(11_f32, color)));
        }
        p.text(
            c,
            Align2::CENTER_CENTER,
            if unknown {
                "…".to_string()
            } else {
                format!("{:.0}%", fract * 100.)
            },
            bold(28.),
            ui.visuals().text_color(),
        );
        let x = r.left() + 148.;
        let y = r.top() + 2.;
        let w = (r.right() - x + 10.) / 4.;
        let rate = if self.elapsed > 0. {
            (pr.bytes as f32 / self.elapsed) as u64
        } else {
            0
        };
        for (i, (label, value, glyph)) in [
            ("Проверено", count(pr.checked), 4),
            ("Групп копий", count(pr.groups), 1),
            ("Можно освободить", human(pr.saved), 8),
            ("Ср. скорость", format!("{}/с", human(rate)), 7),
        ]
        .into_iter()
        .enumerate()
        {
            let a = Rect::from_min_size(pos2(x + w * i as f32, y), vec2(w - 10., 70.));
            p.rect(
                a,
                9,
                panel(ui),
                ui.visuals().widgets.noninteractive.bg_stroke,
                StrokeKind::Inside,
            );
            let co = if i == 2 {
                if self.s.dark {
                    rgb(0x87edc1)
                } else {
                    rgb(0x087952)
                }
            } else {
                accent(ui)
            };
            let left = if w >= 187. {
                icon(p, a.left_center() + vec2(22., 0.), glyph, co);
                a.left() + 44.
            } else {
                a.left() + 11.
            };
            p.text(
                pos2(left, y + 18.),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(13.),
                ui.visuals().weak_text_color(),
            );
            p.text(
                pos2(left, y + 45.),
                Align2::LEFT_CENTER,
                value,
                bold(if w > 205. { 21. } else { 18. }),
                if i == 2 {
                    co
                } else {
                    ui.visuals().text_color()
                },
            );
        }
        let status = if self.scan {
            if stopped {
                "Остановка…"
            } else if paused {
                "На паузе"
            } else {
                &pr.stage
            }
        } else if self.finished {
            "Сканирование завершено"
        } else {
            "Готово к поиску"
        };
        p.text(
            pos2(x, y + 93.),
            Align2::LEFT_CENTER,
            status,
            bold(16.),
            ui.visuals().text_color(),
        );
        let eta = if fract > 0. && self.scan {
            duration(self.elapsed * (1. - fract) / fract)
        } else {
            "—".to_string()
        };
        let stats = format!(
            "Найдено: {}     Пропуски: {}     Прошло: {}     Осталось: ~{}",
            count(pr.found),
            pr.errors,
            duration(self.elapsed),
            eta
        );
        p.text(
            pos2(r.right(), y + 94.),
            Align2::RIGHT_CENTER,
            stats,
            FontId::proportional(13.),
            ui.visuals().weak_text_color(),
        );
        let bar = Rect::from_min_max(pos2(x, y + 116.), pos2(r.right(), y + 123.));
        p.rect_filled(bar, 4, track);
        if fract > 0. {
            p.rect_filled(
                Rect::from_min_size(bar.min, vec2(bar.width() * fract, bar.height())),
                4,
                accent(ui),
            );
        }
        ui.add_space(4.);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(
                !self.scan && !self.s.roots.is_empty() && !self.building,
                |ui| {
                    if primary(
                        ui,
                        if self.finished {
                            "Повторить поиск"
                        } else {
                            "Начать поиск"
                        },
                    )
                    .clicked()
                    {
                        self.start_scan()
                    }
                },
            );
            ui.add_enabled_ui(self.scan && !stopped, |ui| {
                if ui
                    .button(if paused {
                        "Продолжить"
                    } else {
                        "Пауза"
                    })
                    .clicked()
                {
                    self.ctrl.pause.store(!paused, Relaxed)
                }
                if ui.button("Стоп").clicked() {
                    self.ctrl.stop.store(true, Relaxed);
                    self.ctrl.pause.store(false, Relaxed);
                }
            });
            if self.finished && ui.button("Изменить область").clicked() {
                self.clear()
            }
            if pr.errors > 0 && ui.button("К журналу").clicked() {
                self.page = 4;
                self.log = logging::tail();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(!self.scan, |ui| {
                    combo(ui, "mode", &mut self.s.mode, &MODES);
                });
            });
        });
        ui.add_space(5.);
    }

    fn scope(&mut self, ui: &mut Ui) {
        ScrollArea::vertical().show(ui,|ui|{
            ui.add_enabled_ui(!self.scan,|ui|{
                card(ui).show(ui,|ui|{
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui|{
                        ui.label(title("Где искать",19.));
                        ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                            if ui.button("+  Папка").clicked()
                                && let Some(p)=rfd::FileDialog::new().pick_folder()
                                && !self.s.roots.contains(&p){self.s.roots.push(p)}
                            if ui.button("Все диски").clicked(){self.drives=scanner::drives();self.s.roots=self.drives.clone()}
                            if ui.button("Очистить").clicked(){self.s.roots.clear()}
                        });
                    });
                    ui.horizontal_wrapped(|ui|{
                        for d in &self.drives{
                            let selected=self.s.roots.contains(d);
                            let text=format!("Диск {}",path(d));
                            let button=Button::new(title(text,16.)).selected(selected).min_size(vec2(112.,44.));
                            if ui.add(button).on_hover_text(if selected{"Убрать диск"}else{"Добавить диск"}).clicked(){
                                if selected{self.s.roots.retain(|p|p!=d)}else{self.s.roots.push(d.clone())}
                            }
                        }
                        if ui.button("Обновить диски").clicked(){self.drives=scanner::drives()}
                    });
                    if self.s.roots.is_empty(){ui.label("Выберите хотя бы один диск или добавьте папку.");}
                    let drives=&self.drives;
                    self.s.roots.retain(|r|{
                        drives.contains(r)||ui.horizontal(|ui|{
                            let keep=!ui.small_button("Убрать").clicked();ui.label(path(r));keep
                        }).inner
                    });
                });
                ui.add_space(6.);
                card(ui).show(ui,|ui|{
                    ui.set_width(ui.available_width());
                    ui.label(title("Параметры поиска",17.));
                    ui.horizontal_wrapped(|ui|{
                        ui.label(format!("Исключено папок: {}    Расширений: {}",self.s.excluded.len(),self.s.extensions.len()));
                        if ui.button("Изменить исключения").clicked(){self.page=2;}
                    });
                    ui.label("Программа проверит содержимое файлов. После поиска вы сможете выбрать копии вручную.");
                });
            });
        });
    }
    fn options(&mut self, ui: &mut Ui) {
        ScrollArea::vertical().show(ui,|ui|{
            if self.scan{ui.label("Изменения вступят в силу при следующем поиске.");}
            card(ui).show(ui,|ui|{
                ui.set_width(ui.available_width());
                match self.page{
                    2=>{
                        ui.label(title("Исключённые папки",18.));
                        if ui.button("+  Добавить папку").clicked()
                            && let Some(p)=rfd::FileDialog::new().pick_folder()
                            && !self.s.excluded.contains(&p){self.s.excluded.push(p)}
                        self.s.excluded.retain(|p|ui.horizontal(|ui|{let keep=!ui.button("Убрать").clicked();ui.label(path(p));keep}).inner);
                        ui.separator();ui.label(title("Расширения через запятую",16.));
                        ui.add(TextEdit::singleline(&mut self.ext).hint_text("tmp, bak, log").desired_width(450.));
                        ui.label(title("Диапазон размеров в байтах",16.));
                        ui.horizontal_wrapped(|ui|{
                            ui.label("От");ui.add(DragValue::new(&mut self.s.min));
                            let mut limited=self.s.max!=u64::MAX;
                            if ui.checkbox(&mut limited,"Ограничить сверху").changed(){self.s.max=if limited{1024*1024*1024}else{u64::MAX};}
                            if limited{ui.label("До");ui.add(DragValue::new(&mut self.s.max));}
                        });
                        if self.s.min>self.s.max{ui.colored_label(Color32::RED,"Минимум превышает максимум");}
                    }
                    3=>{
                        ui.label(title("Производительность",18.));
                        for (i,d) in ["Минимальная нагрузка","Автоматический выбор параллелизма","Больше одновременных операций чтения"].iter().enumerate(){
                            ui.radio_value(&mut self.s.mode,i,format!("{}   ·   {d}",MODES[i]));
                        }
                        ui.separator();ui.label(title("Приоритетная папка",18.));
                        ui.label("При автоматическом выборе останется как минимум один экземпляр из этой папки, если он найден в группе.");
                        ui.horizontal(|ui|{
                            if ui.button("Выбрать папку").clicked()&&let Some(p)=rfd::FileDialog::new().pick_folder(){self.s.priority=p}
                            if ui.button("Сбросить").clicked(){self.s.priority.clear();}
                            ui.label(path(&self.s.priority));
                        });
                        ui.separator();ui.checkbox(&mut self.s.dark,"Тёмная тема");
                    }
                    4=>{
                        if ui.button("Обновить").clicked(){self.log=logging::tail();}
                        ui.label(format!("Каталог журнала и кеша   {}",path(&crate::data())));
                        ui.separator();
                        ui.label(if self.log.is_empty(){"Записей пока нет"}else{&self.log});
                    }
                    _=>{
                        ui.label(title(format!("Дубль   {}",env!("CARGO_PKG_VERSION")),24.));
                        ui.label("Локальный поиск идентичных файлов для Windows 11.");
                        ui.label("Размер  →  Частичный хеш  →  BLAKE3  →  Побайтовая проверка");
                        ui.label("Оценка экономии показывает логический размер лишних копий. Реальное изменение свободного места зависит от файловой системы и очистки корзины.");
                        ui.label("Системные файлы доступны только для просмотра. Пропущенные объекты и ошибки фиксируются в журнале.");
                        ui.label(format!("Данные приложения   {}",path(&crate::data())));
                    }
                }
            });
            if (self.page==2||self.page==3)&&primary(ui,"Сохранить").clicked(){self.notice="Настройки сохранены".into();self.save();}
        });
    }
    fn results(&mut self, ui: &mut Ui) {
        if self.groups.is_empty() {
            card(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(title(
                    if self.finished {
                        "Дубликатов не найдено"
                    } else if self.scan {
                        "Дождитесь окончания сканирования"
                    } else {
                        "Запустите поиск дубликатов"
                    },
                    18.,
                ));
                if self.page != 0 && ui.button("К сканированию").clicked() {
                    self.page = 0
                }
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.label(title(format!("Группы  ·  {}", self.view.groups), 17.).color(accent(ui)));
            let width = (ui.available_width() - 310.).clamp(115., 430.);
            self.refresh |= ui
                .add(
                    TextEdit::singleline(&mut self.query)
                        .desired_width(width)
                        .hint_text("Поиск по имени или пути"),
                )
                .changed();
            self.refresh |= combo(ui, "filter", &mut self.filter, &FILTER);
            self.refresh |= combo(ui, "sort", &mut self.sort, &SORT);
            if self.building {
                ui.spinner();
            }
        });
        let h = (ui.available_height() - 94.).max(105.);
        let w = ui.available_width();
        let sidebar = (w * 0.28).clamp(225., 340.);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                vec2(w - sidebar - 9., h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_max_height(h);
                    ui.set_min_height(h);
                    ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .max_height(h)
                        .show_rows(ui, 49., self.view.rows.len(), |ui, range| {
                            for idx in range {
                                let (i, j) = self.view.rows[idx];
                                self.row(ui, i, j);
                            }
                        });
                },
            );
            ui.allocate_ui_with_layout(vec2(sidebar, h), Layout::top_down(Align::Min), |ui| {
                ScrollArea::vertical()
                    .id_salt("preview")
                    .max_height(h)
                    .show(ui, |ui| self.preview_panel(ui));
            });
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(title(
                format!(
                    "Выбрано: {}   ·   {}",
                    self.selection.paths.len(),
                    human(self.selection.bytes)
                ),
                14.,
            ));
            if ui.button("Снять выбор").clicked() {
                self.selection = Selection::default()
            }
            ui.menu_button("Автовыбор", |ui| {
                ui.label("Во всех группах, включая скрытые фильтром");
                for (n, txt) in [(1, "Выбрать старые копии"), (2, "Выбрать новые копии")]
                {
                    if ui.button(txt).clicked() {
                        ui.close();
                        self.working = true;
                        let (g, p, tx) = (
                            self.groups.clone(),
                            self.s.priority.clone(),
                            self.tx.clone(),
                        );
                        std::thread::spawn(move || {
                            let mut s = Selection::default();
                            for (i, group) in g.iter().enumerate() {
                                s.select_group(i, group, n, &p)
                            }
                            let _ = tx.send(Event::Pick(s));
                        });
                    }
                }
            });
            ui.menu_button("Экспорт", |ui| {
                for ext in ["csv", "json"] {
                    if ui
                        .button(format!("Все группы · {}", ext.to_uppercase()))
                        .clicked()
                    {
                        ui.close();
                        if let Some(p) = rfd::FileDialog::new()
                            .set_file_name(format!("Дубликаты.{ext}"))
                            .add_filter(ext, &[ext])
                            .save_file()
                        {
                            self.working = true;
                            let (g, tx) = (self.groups.clone(), self.tx.clone());
                            std::thread::spawn(move || {
                                let _ = tx.send(Event::Export(crate::export(&g, &p)));
                            });
                        }
                    }
                }
            });
        });
        ui.add_enabled_ui(!self.selection.paths.is_empty() && !self.building, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Переместить в папку").clicked()
                    && let Some(p) = rfd::FileDialog::new().pick_folder()
                {
                    self.ask = Some(Action::Move(p))
                }
                if primary(ui, "В корзину").clicked() {
                    self.ask = Some(Action::Trash)
                }
                if ui.button("Удалить навсегда").clicked() {
                    self.irreversible = false;
                    self.ask = Some(Action::Delete)
                }
            });
        });
    }
    fn row(&mut self, ui: &mut Ui, i: usize, j: usize) {
        let g = &self.groups[i];
        let files = &g.files;
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 49.), Sense::hover());
        let p = ui.painter();
        let active = self.focus == Some((i, j));
        let header = j == TOP;
        let mut area = r;
        area.min.x += 42.;
        let hit = ui
            .interact(area, ui.id().with(("file", i, j)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let text = ui.visuals().text_color();
        let muted = ui.visuals().weak_text_color();
        let bg = if active {
            ui.visuals().selection.bg_fill
        } else if hit.hovered() {
            ui.visuals().widgets.inactive.bg_fill
        } else if header {
            panel(ui)
        } else {
            ui.visuals().panel_fill
        };
        p.rect_filled(r, 7, bg);
        let left = r.left_center();
        let indent = if header { 72. } else { 46. };
        let at = |x, y| left + vec2(x, y);
        let n = self.selection.sizes.get(&i).copied().unwrap_or_default();
        let mut yes = if header {
            n > 0
        } else {
            self.selection.paths.contains(&files[j].path)
        };
        let locked = !header && (files[j].protected || !yes && n + 1 >= files.len());
        let check = ui.interact(
            Rect::from_center_size(at(20., 0.), Vec2::splat(30.)),
            ui.id().with(("pick", i, j)),
            Sense::click(),
        );
        let bx = Rect::from_center_size(at(20., 0.), Vec2::splat(17.));
        if locked {
            p.rect_stroke(
                bx.shrink2(vec2(2., 3.)).translate(vec2(0., 2.)),
                2,
                Stroke::new(1.3_f32, muted),
                StrokeKind::Inside,
            );
            p.rect_stroke(
                Rect::from_center_size(at(20., -5.), vec2(8., 6.)),
                3,
                Stroke::new(1.2_f32, muted),
                StrokeKind::Inside,
            );
            check.on_hover_text(if files[j].protected {
                "Файл защищён"
            } else {
                "Один экземпляр должен остаться"
            });
        } else {
            p.rect(
                bx,
                4,
                if yes { PURPLE } else { Color32::TRANSPARENT },
                Stroke::new(
                    1.5_f32,
                    if yes || check.hovered() {
                        accent(ui)
                    } else {
                        muted
                    },
                ),
                StrokeKind::Inside,
            );
            if yes {
                p.add(Shape::line(
                    vec![at(15., 0.), at(19., 4.), at(25., -4.)],
                    Stroke::new(2_f32, Color32::WHITE),
                ));
            }
            if check
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(if header {
                    "Выбрать копии группы, оставив оригинал"
                } else {
                    "Изменить выбор"
                })
                .clicked()
            {
                yes = !yes;
                if header {
                    if yes {
                        self.selection.select_group(i, g, 0, &self.s.priority)
                    } else {
                        for k in 0..files.len() {
                            self.selection.set(i, g, k, false)
                        }
                    }
                } else {
                    self.selection.set(i, g, j, yes)
                }
            }
        }
        if header {
            icon(p, at(49., 0.), 1, accent(ui));
            p.text(
                at(indent, -9.),
                Align2::LEFT_CENTER,
                format!("Группа {}   ·   Файлов: {}", i + 1, files.len()),
                bold(15.),
                text,
            );
            p.text(
                at(indent, 10.),
                Align2::LEFT_CENTER,
                format!(
                    "{}   ·   Экономия {}",
                    human(files[0].size),
                    human(files[0].size.saturating_mul((files.len() - 1) as u64))
                ),
                FontId::proportional(13.),
                muted,
            );
            let d = if self.collapsed.contains(&i) { 1. } else { -1. };
            let c = r.right_center() - vec2(20., 0.);
            p.add(Shape::line(
                vec![
                    c + vec2(-5., -d * 2.),
                    c + vec2(0., d * 3.),
                    c + vec2(5., -d * 2.),
                ],
                Stroke::new(1.6_f32, text),
            ));
            if hit.clicked() {
                if !self.collapsed.insert(i) {
                    self.collapsed.remove(&i);
                }
                self.refresh = true;
            }
        } else {
            let f = &files[j];
            let full = path(&f.path);
            let mut clip = r;
            clip.max.x -= 148.;
            let q = p.with_clip_rect(clip);
            q.text(
                at(indent, -10.),
                Align2::LEFT_CENTER,
                name(&f.path),
                bold(14.),
                text,
            );
            q.text(
                at(indent, 9.),
                Align2::LEFT_CENTER,
                &full,
                FontId::proportional(13.),
                muted,
            );
            p.text(
                r.right_center() - vec2(10., 10.),
                Align2::RIGHT_CENTER,
                human(f.size),
                FontId::proportional(13.),
                text,
            );
            p.text(
                r.right_center() - vec2(10., -9.),
                Align2::RIGHT_CENTER,
                date(f.modified),
                FontId::proportional(12.),
                muted,
            );
            if hit.on_hover_text(full).clicked() {
                self.focus = Some((i, j));
                self.preview();
            }
        }
    }

    fn preview_panel(&mut self, ui: &mut Ui) {
        card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(title("Предпросмотр", 17.));
            if let Some((i, j)) = self.focus {
                let f = &self.groups[i].files[j];
                if self.loading {
                    ui.spinner();
                } else if let Some(tex) = &self.tex {
                    ui.add(
                        Image::new(tex)
                            .max_size(vec2(ui.available_width(), 145.))
                            .corner_radius(6),
                    );
                } else if !self.preview_info.is_empty() {
                    ui.label(&self.preview_info);
                }
                ui.label(title(name(&f.path), 14.));
                ui.label(format!(
                    "Размер  ·  {}\nСоздан  ·  {}\nИзменён  ·  {}",
                    human(f.size),
                    date(f.created),
                    date(f.modified)
                ));
                if f.protected {
                    ui.label(RichText::new("Файл защищён").color(accent(ui)));
                }
                ui.add(Label::new(path(&f.path)).wrap().selectable(true));
                let file = f.path.clone();
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Открыть").clicked() {
                        self.launch = Some(file.clone());
                    }
                    if ui.button("В папке").clicked()
                        && let Err(e) = explorer().arg("/select,").arg(&file).spawn()
                    {
                        self.issue(e);
                    }
                });
            } else {
                ui.label("Выберите файл");
            }
        });
    }
    fn dialogs(&mut self, ctx: &Context) {
        if let Some(file) = self.launch.clone() {
            Modal::new(Id::new("open")).show(ctx, |ui| {
                ui.set_width(440.);
                ui.label(title("Открыть файл в Windows?", 20.));
                ui.label(path(&file));
                ui.label(
                    "Файл может содержать исполняемый код. Открывайте только доверенные файлы.",
                );
                ui.horizontal(|ui| {
                    if ui.button("Отмена").clicked() {
                        self.launch = None;
                    }
                    if ui.button("Открыть").clicked() {
                        if let Err(e) = explorer().arg(&file).spawn() {
                            self.issue(e)
                        }
                        self.launch = None;
                    }
                });
            });
        }
        if let Some(a) = self.ask.clone() {
            Modal::new(Id::new("action")).show(ctx, |ui| {
                ui.set_width(460.);
                let label = match &a {
                    Action::Delete => "Удалить навсегда",
                    Action::Move(_) => "Переместить",
                    Action::Trash => "Отправить в корзину",
                };
                ui.label(title(format!("{label}?"), 20.));
                ui.label(format!(
                    "Выбрано файлов: {}   ·   Объём: {}",
                    self.selection.paths.len(),
                    human(self.selection.bytes)
                ));
                ui.label("Будут обработаны все отмеченные файлы, в том числе скрытые фильтром.");
                if let Action::Move(dst) = &a {
                    ui.label(format!("Назначение: {}", path(dst)));
                }
                if matches!(a, Action::Trash) {
                    ui.label("Место освободится после очистки корзины.");
                }
                ScrollArea::vertical().max_height(140.).show(ui, |ui| {
                    for f in self.selection.paths.iter().take(100) {
                        ui.label(path(f));
                    }
                    if self.selection.paths.len() > 100 {
                        ui.label("Показаны первые 100 файлов");
                    }
                });
                if matches!(a, Action::Delete) {
                    ui.checkbox(
                        &mut self.irreversible,
                        "Подтверждаю удаление без возможности отмены",
                    );
                }
                ui.horizontal(|ui| {
                    if ui.button("Отмена").clicked() {
                        self.ask = None;
                    }
                    ui.add_enabled_ui(!matches!(a, Action::Delete) || self.irreversible, |ui| {
                        if primary(ui, label).clicked() {
                            self.ask = None;
                            self.working = true;
                            let (tx, g, s) = (
                                self.tx.clone(),
                                self.groups.clone(),
                                std::mem::take(&mut self.selection),
                            );
                            std::thread::spawn(move || {
                                let _ = tx.send(Event::Op(file_operations::apply(&g, &s.paths, a)));
                            });
                        }
                    });
                });
            });
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.events(ctx);
        self.theme(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.working || self.scan {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                if self.scan {
                    self.ctrl.stop.store(true, Relaxed);
                    self.ctrl.pause.store(false, Relaxed);
                }
                self.notice = "Дождитесь окончания операции, затем закройте окно".into();
            } else {
                self.save();
            }
        }
        self.nav(ctx);
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(ctx.style().visuals.panel_fill)
                    .inner_margin(18),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(!self.working, |ui| {
                    ui.label(title(
                        if self.page == 0 {
                            "Сканирование системы"
                        } else {
                            NAV[self.page]
                        },
                        25.,
                    ));
                    if !self.notice.is_empty() {
                        ui.horizontal(|ui| {
                            if ui.small_button("×").clicked() {
                                self.notice.clear();
                            }
                            ui.add(
                                Label::new(RichText::new(&self.notice).color(accent(ui)))
                                    .truncate(),
                            )
                            .on_hover_text(&self.notice);
                        });
                    }
                    if self.page == 0 {
                        self.dashboard(ui);
                        if !self.finished {
                            self.scope(ui)
                        } else {
                            self.results(ui)
                        }
                    } else if self.page == 1 {
                        self.results(ui)
                    } else {
                        self.options(ui)
                    }
                });
            });
        if self.working {
            Modal::new(Id::new("work")).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Выполняется операция…");
                });
            });
        }
        self.dialogs(ctx);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Entry;
    #[test]
    fn selection_preserves_priority_and_last() {
        let g = Group {
            files: ["C:\\old\\a", "C:\\keep\\b", "C:\\new\\c"]
                .iter()
                .enumerate()
                .map(|(i, p)| Entry {
                    path: PathBuf::from(p),
                    size: 5,
                    created: 0,
                    modified: i as u64,
                    id: i.to_string(),
                    protected: false,
                })
                .collect(),
        };
        let mut s = Selection::default();
        s.select_group(0, &g, 1, Path::new("c:\\KEEP"));
        assert!(!s.paths.contains(&g.files[1].path));
        s.set(0, &g, 1, true);
        assert_eq!(s.paths.len(), 2);
        s.select_group(0, &g, 2, Path::new(""));
        assert!(!s.paths.contains(&g.files[0].path));
        assert_eq!(s.bytes, 10);
    }
}
