//! Iconos de los chips del prompt (carpeta y rama), dibujados a mano para no depender de
//! una Nerd Font. Son trazos sobre una caja de 24×24 unidades, como los iconos Lucide, que se
//! rasterizan con antialiasing a partir de la distancia de cada píxel al trazo.

use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Folder,
    /// Contorno con espacio abajo a la derecha para la insignia del árbol.
    FolderBadge,
    Branch,
    /// Vista previa de un fichero sin miniatura.
    File,
    // Panel de cambios
    ChevronDown,
    ChevronRight,
    Maximize,
    Minimize,
    Close,
    Unfold,
    // Teclas de los atajos (⌘ ⇧ ⌃ ⌥ ⇥ ↑ ↓): las fuentes de reserva las dan con otro tamaño
    // y otra línea base que las letras de la fuente monoespaciada.
    Command,
    Shift,
    Control,
    Option,
    Tab,
    ArrowUp,
    ArrowDown,
    // Paneles inteligentes (agentes y puertos) y sus botones.
    Bot,
    Globe,
    ExternalLink,
    Copy,
    Stop,
    ArrowRight,
    /// Navegador: atrás.
    ArrowLeft,
    Reload,
    Trash,
    /// Panel de procesos: la línea de un pulso.
    Activity,
    /// Buscador del panel de procesos: una lupa.
    Search,
    /// Pestaña sin agente: una terminal pequeña con su prompt.
    Terminal,
    // Pantalla de inicio: adjuntar, dictar, permisos del agente y la opción elegida de un menú.
    Paperclip,
    Mic,
    Shield,
    ShieldOff,
    Check,
    // Barra lateral de agentes: plegarla y desplegarla, nuevo proyecto y nueva sesión.
    PanelLeftClose,
    PanelLeftOpen,
    FolderPlus,
    SquarePen,
    // Archivar un agente, recuperarlo del archivo.
    Archive,
    ArchiveRestore,
    /// La tecla ⏎: enviar el mensaje de la pantalla de inicio.
    Return,
    /// Uso de los agentes: unos ejes con tres barras (Lucide `chart-column`).
    Chart,
    // Cabecera de los paneles flotantes.
    /// Plegar en una píldora.
    Minus,
    /// Volver al mosaico (Lucide `columns-2`).
    Columns,
    /// Despegar un panel para hacerlo flotar (Lucide `picture-in-picture-2`).
    Float,
    /// Sesión nueva en la carpeta de un grupo de la barra lateral (Lucide `plus`).
    Plus,
    /// Control remoto desde el móvil (Lucide `smartphone`).
    Smartphone,
    /// Plegar todas las carpetas del árbol de ficheros (Lucide `chevrons-down-up`).
    Fold,
}

/// Grosor del trazo, en unidades de la caja de 24.
const STROKE: f32 = 2.0;

impl Icon {
    /// Icono de cada tipo de chip.
    pub fn for_chip(kind: &str) -> Option<Icon> {
        match kind {
            "dir" => Some(Icon::Folder),
            "git" => Some(Icon::Branch),
            _ => None,
        }
    }

    /// Icono de cada símbolo de tecla de un atajo.
    pub fn for_key(c: char) -> Option<Icon> {
        match c {
            '⌘' => Some(Icon::Command),
            '⇧' => Some(Icon::Shift),
            '⌃' => Some(Icon::Control),
            '⌥' => Some(Icon::Option),
            '⇥' => Some(Icon::Tab),
            '↑' => Some(Icon::ArrowUp),
            '↓' => Some(Icon::ArrowDown),
            '⏎' => Some(Icon::Return),
            _ => None,
        }
    }

    /// Clave para la caché de glifos: un carácter de los planos privados (15 y 16) por icono y
    /// tamaño. Con 0x800 tamaños por icono caben 63 iconos antes del último carácter de Unicode.
    pub fn cache_key(self, size: u32) -> char {
        let base = 0xF0000 + (self as u32) * 0x800;
        char::from_u32(base + size.min(0x7FF)).unwrap_or('\u{F0000}')
    }

    fn shape(self) -> Shape {
        match self {
            Icon::Folder | Icon::FolderBadge => {
                let mut p = Vec::new();
                if self == Icon::FolderBadge {
                    p.push((22.0, 9.0));
                } else {
                    arc(&mut p, (20.0, 18.0), 2.0, 90.0, 0.0);
                }
                arc(&mut p, (20.0, 8.0), 2.0, 0.0, -90.0);
                p.extend_from_slice(&[(12.1, 6.0), (10.4, 5.1), (9.6, 3.9), (7.9, 3.0)]);
                arc(&mut p, (4.0, 5.0), 2.0, -90.0, -180.0);
                arc(&mut p, (4.0, 18.0), 2.0, 180.0, 90.0);
                p.push(if self == Icon::FolderBadge { (9.0, 20.0) } else { p[0] });
                Shape { lines: vec![p], rings: vec![] }
            },
            Icon::File => {
                let mut p = vec![(15.0, 2.0), (6.0, 2.0)];
                arc(&mut p, (6.0, 4.0), 2.0, -90.0, -180.0);
                arc(&mut p, (6.0, 20.0), 2.0, 180.0, 90.0);
                arc(&mut p, (18.0, 20.0), 2.0, 90.0, 0.0);
                p.extend_from_slice(&[(20.0, 7.0), (15.0, 2.0)]);
                let mut fold = vec![(14.0, 2.0)];
                arc(&mut fold, (16.0, 6.0), 2.0, 180.0, 90.0);
                fold.push((20.0, 8.0));
                Shape { lines: vec![p, fold], rings: vec![] }
            },
            Icon::Branch => {
                let mut curve = Vec::new();
                arc(&mut curve, (9.0, 9.0), 9.0, 0.0, 90.0);
                Shape {
                    lines: vec![vec![(6.0, 3.0), (6.0, 15.0)], curve],
                    rings: vec![((18.0, 6.0), 3.0), ((6.0, 18.0), 3.0)],
                }
            },
            Icon::ChevronDown => lines(vec![vec![(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]]),
            Icon::ChevronRight => lines(vec![vec![(9.0, 6.0), (15.0, 12.0), (9.0, 18.0)]]),
            Icon::Maximize => lines(vec![
                vec![(15.0, 3.0), (21.0, 3.0), (21.0, 9.0)],
                vec![(9.0, 21.0), (3.0, 21.0), (3.0, 15.0)],
                vec![(21.0, 3.0), (14.0, 10.0)],
                vec![(3.0, 21.0), (10.0, 14.0)],
            ]),
            Icon::Minimize => lines(vec![
                vec![(4.0, 14.0), (10.0, 14.0), (10.0, 20.0)],
                vec![(20.0, 10.0), (14.0, 10.0), (14.0, 4.0)],
                vec![(14.0, 10.0), (21.0, 3.0)],
                vec![(3.0, 21.0), (10.0, 14.0)],
            ]),
            Icon::Close => lines(vec![vec![(18.0, 6.0), (6.0, 18.0)], vec![(6.0, 6.0), (18.0, 18.0)]]),
            Icon::Unfold => {
                lines(vec![vec![(7.0, 15.0), (12.0, 20.0), (17.0, 15.0)], vec![(7.0, 9.0), (12.0, 4.0), (17.0, 9.0)]])
            },
            Icon::Fold => {
                lines(vec![vec![(7.0, 20.0), (12.0, 15.0), (17.0, 20.0)], vec![(7.0, 4.0), (12.0, 9.0), (17.0, 4.0)]])
            },
            Icon::Command => {
                // Cuadrado central con un lazo de 3/4 de vuelta en cada esquina.
                let (lo, hi, r) = (7.0, 17.0, 2.5);
                let mut l = vec![
                    vec![(lo + r, lo), (lo + r, hi)],
                    vec![(hi - r, lo), (hi - r, hi)],
                    vec![(lo, lo + r), (hi, lo + r)],
                    vec![(lo, hi - r), (hi, hi - r)],
                ];
                for (c, a0) in [((lo, lo), 90.0), ((hi, lo), 180.0), ((hi, hi), 270.0), ((lo, hi), 0.0)] {
                    let mut p = Vec::new();
                    arc(&mut p, c, r, a0, a0 + 270.0);
                    l.push(p);
                }
                lines(l)
            },
            Icon::Shift => lines(vec![vec![
                (12.0, 4.0),
                (19.5, 11.5),
                (15.0, 11.5),
                (15.0, 20.0),
                (9.0, 20.0),
                (9.0, 11.5),
                (4.5, 11.5),
                (12.0, 4.0),
            ]]),
            Icon::Control => lines(vec![vec![(6.0, 15.0), (12.0, 9.0), (18.0, 15.0)]]),
            Icon::Option => {
                lines(vec![vec![(4.0, 5.0), (9.5, 5.0), (14.5, 19.0), (20.0, 19.0)], vec![(14.0, 5.0), (20.0, 5.0)]])
            },
            Icon::Tab => lines(vec![
                vec![(4.0, 12.0), (16.0, 12.0)],
                vec![(10.5, 6.5), (16.0, 12.0), (10.5, 17.5)],
                vec![(20.0, 5.5), (20.0, 18.5)],
            ]),
            Icon::ArrowUp => lines(vec![vec![(5.0, 12.0), (12.0, 5.0), (19.0, 12.0)], vec![(12.0, 5.0), (12.0, 19.0)]]),
            Icon::ArrowDown => {
                lines(vec![vec![(5.0, 12.0), (12.0, 19.0), (19.0, 12.0)], vec![(12.0, 5.0), (12.0, 19.0)]])
            },
            Icon::Bot => lines(vec![
                vec![(12.0, 8.0), (12.0, 4.0), (8.0, 4.0)],
                rounded_rect(4.0, 8.0, 16.0, 12.0, 2.0),
                vec![(2.0, 14.0), (4.0, 14.0)],
                vec![(20.0, 14.0), (22.0, 14.0)],
                vec![(15.0, 13.0), (15.0, 15.0)],
                vec![(9.0, 13.0), (9.0, 15.0)],
            ]),
            Icon::Globe => {
                // Meridiano: una elipse de 4 × 10 (los dos arcos de Lucide).
                let meridian: Vec<(f32, f32)> = (0..=36)
                    .map(|i| {
                        let a = i as f32 * 10.0 * PI / 180.0;
                        (12.0 + 4.0 * a.cos(), 12.0 + 10.0 * a.sin())
                    })
                    .collect();
                Shape { lines: vec![meridian, vec![(2.0, 12.0), (22.0, 12.0)]], rings: vec![((12.0, 12.0), 10.0)] }
            },
            Icon::ExternalLink => {
                let mut frame = vec![(18.0, 13.0)];
                arc(&mut frame, (16.0, 19.0), 2.0, 0.0, 90.0);
                arc(&mut frame, (5.0, 19.0), 2.0, 90.0, 180.0);
                arc(&mut frame, (5.0, 8.0), 2.0, 180.0, 270.0);
                frame.push((11.0, 6.0));
                lines(vec![vec![(15.0, 3.0), (21.0, 3.0), (21.0, 9.0)], vec![(10.0, 14.0), (21.0, 3.0)], frame])
            },
            Icon::Copy => {
                let mut back = Vec::new();
                arc(&mut back, (4.0, 14.0), 2.0, 90.0, 180.0);
                arc(&mut back, (4.0, 4.0), 2.0, 180.0, 270.0);
                arc(&mut back, (14.0, 4.0), 2.0, 270.0, 360.0);
                lines(vec![rounded_rect(8.0, 8.0, 14.0, 14.0, 2.0), back])
            },
            Icon::Stop => lines(vec![rounded_rect(6.0, 6.0, 12.0, 12.0, 2.0)]),
            Icon::ArrowRight => {
                lines(vec![vec![(5.0, 12.0), (19.0, 12.0)], vec![(12.0, 5.0), (19.0, 12.0), (12.0, 19.0)]])
            },
            Icon::ArrowLeft => {
                lines(vec![vec![(19.0, 12.0), (5.0, 12.0)], vec![(12.0, 5.0), (5.0, 12.0), (12.0, 19.0)]])
            },
            Icon::Reload => {
                let mut circle = Vec::new();
                arc(&mut circle, (12.0, 12.0), 9.0, 0.0, 315.0);
                circle.push((21.0, 8.0));
                lines(vec![circle, vec![(21.0, 3.0), (21.0, 8.0), (16.0, 8.0)]])
            },
            Icon::Activity => {
                lines(vec![vec![(22.0, 12.0), (18.0, 12.0), (15.0, 21.0), (9.0, 3.0), (6.0, 12.0), (2.0, 12.0)]])
            },
            Icon::Search => Shape { lines: vec![vec![(21.0, 21.0), (16.65, 16.65)]], rings: vec![((11.0, 11.0), 8.0)] },
            Icon::Terminal => lines(vec![
                rounded_rect(3.0, 3.0, 18.0, 18.0, 2.0),
                vec![(7.0, 8.0), (10.0, 11.0), (7.0, 14.0)],
                vec![(12.0, 15.0), (16.0, 15.0)],
            ]),
            Icon::Paperclip => {
                // Tres tramos paralelos unidos por curvas, en vertical, y girado 45°.
                let mut p = vec![(14.0, 8.0), (14.0, 16.0)];
                arc(&mut p, (12.0, 16.0), 2.0, 0.0, 180.0);
                p.push((10.0, 5.0));
                arc(&mut p, (13.0, 5.0), 3.0, 180.0, 360.0);
                p.push((16.0, 18.0));
                arc(&mut p, (12.0, 18.0), 4.0, 0.0, 180.0);
                p.push((8.0, 9.0));
                let (sin, cos) = (PI / 4.0).sin_cos();
                let p = p
                    .into_iter()
                    .map(|(x, y)| {
                        (12.0 + (x - 12.0) * cos - (y - 12.0) * sin, 12.0 + (x - 12.0) * sin + (y - 12.0) * cos)
                    })
                    .collect();
                lines(vec![p])
            },
            Icon::Mic => {
                let mut stand = vec![(19.0, 10.0)];
                arc(&mut stand, (12.0, 12.0), 7.0, 0.0, 180.0);
                stand.push((5.0, 10.0));
                lines(vec![rounded_rect(9.0, 2.0, 6.0, 13.0, 3.0), stand, vec![(12.0, 19.0), (12.0, 22.0)]])
            },
            Icon::Shield => lines(vec![shield()]),
            Icon::ShieldOff => lines(vec![shield(), vec![(2.5, 2.5), (21.5, 21.5)]]),
            Icon::Check => lines(vec![vec![(20.0, 6.0), (9.0, 17.0), (4.0, 12.0)]]),
            Icon::PanelLeftClose => lines(vec![
                rounded_rect(3.0, 3.0, 18.0, 18.0, 2.0),
                vec![(9.0, 3.0), (9.0, 21.0)],
                vec![(16.0, 15.0), (13.0, 12.0), (16.0, 9.0)],
            ]),
            Icon::PanelLeftOpen => lines(vec![
                rounded_rect(3.0, 3.0, 18.0, 18.0, 2.0),
                vec![(9.0, 3.0), (9.0, 21.0)],
                vec![(14.0, 9.0), (17.0, 12.0), (14.0, 15.0)],
            ]),
            Icon::FolderPlus => {
                let mut l = Icon::Folder.shape().lines;
                l.push(vec![(12.0, 10.0), (12.0, 16.0)]);
                l.push(vec![(9.0, 13.0), (15.0, 13.0)]);
                lines(l)
            },
            Icon::SquarePen => {
                let mut frame = vec![(12.0, 3.0), (5.0, 3.0)];
                arc(&mut frame, (5.0, 5.0), 2.0, 270.0, 180.0);
                arc(&mut frame, (5.0, 19.0), 2.0, 180.0, 90.0);
                arc(&mut frame, (19.0, 19.0), 2.0, 90.0, 0.0);
                frame.push((21.0, 12.0));
                // El lápiz en diagonal, con la punta abajo a la izquierda.
                let pen = vec![(19.4, 2.9), (21.1, 4.6), (12.4, 13.3), (8.6, 15.4), (10.7, 11.6), (19.4, 2.9)];
                lines(vec![frame, pen])
            },
            Icon::Archive => {
                let mut body = vec![(4.0, 8.0)];
                arc(&mut body, (6.0, 19.0), 2.0, 180.0, 90.0);
                arc(&mut body, (18.0, 19.0), 2.0, 90.0, 0.0);
                body.push((20.0, 8.0));
                lines(vec![rounded_rect(2.0, 3.0, 20.0, 5.0, 1.0), body, vec![(10.0, 12.0), (14.0, 12.0)]])
            },
            Icon::Minus => lines(vec![vec![(5.0, 12.0), (19.0, 12.0)]]),
            Icon::Plus => lines(vec![vec![(5.0, 12.0), (19.0, 12.0)], vec![(12.0, 5.0), (12.0, 19.0)]]),
            Icon::Columns => lines(vec![rounded_rect(3.0, 3.0, 18.0, 18.0, 2.0), vec![(12.0, 3.0), (12.0, 21.0)]]),
            Icon::Smartphone => lines(vec![rounded_rect(5.0, 2.0, 14.0, 20.0, 2.0), vec![(11.6, 18.0), (12.4, 18.0)]]),
            Icon::Chart => {
                let mut axis = vec![(3.0, 3.0), (3.0, 19.0)];
                arc(&mut axis, (5.0, 19.0), 2.0, 180.0, 90.0);
                axis.push((21.0, 21.0));
                lines(vec![
                    axis,
                    vec![(18.0, 17.0), (18.0, 9.0)],
                    vec![(13.0, 17.0), (13.0, 5.0)],
                    vec![(8.0, 17.0), (8.0, 14.0)],
                ])
            },
            Icon::Return => {
                // Lucide `corner-down-left`: baja por la derecha, dobla y sale hacia la izquierda.
                let mut stem = vec![(20.0, 4.0)];
                arc(&mut stem, (16.0, 11.0), 4.0, 0.0, 90.0);
                stem.push((4.0, 15.0));
                lines(vec![stem, vec![(9.0, 10.0), (4.0, 15.0), (9.0, 20.0)]])
            },
            Icon::ArchiveRestore => {
                // La caja abierta por delante, con una flecha que sale hacia arriba.
                let mut left = vec![(4.0, 8.0)];
                arc(&mut left, (6.0, 19.0), 2.0, 180.0, 90.0);
                left.push((8.0, 21.0));
                let mut right = vec![(20.0, 8.0)];
                arc(&mut right, (18.0, 19.0), 2.0, 0.0, 90.0);
                right.push((16.0, 21.0));
                lines(vec![
                    rounded_rect(2.0, 3.0, 20.0, 5.0, 1.0),
                    left,
                    right,
                    vec![(9.0, 15.0), (12.0, 12.0), (15.0, 15.0)],
                    vec![(12.0, 12.0), (12.0, 21.0)],
                ])
            },
            Icon::Trash => {
                let mut can = vec![(19.0, 6.0)];
                arc(&mut can, (17.0, 20.0), 2.0, 0.0, 90.0);
                arc(&mut can, (7.0, 20.0), 2.0, 90.0, 180.0);
                can.push((5.0, 6.0));
                let mut handle = vec![(8.0, 6.0)];
                arc(&mut handle, (10.0, 4.0), 2.0, 180.0, 270.0);
                arc(&mut handle, (14.0, 4.0), 2.0, 270.0, 360.0);
                handle.push((16.0, 6.0));
                lines(vec![
                    vec![(3.0, 6.0), (21.0, 6.0)],
                    can,
                    handle,
                    vec![(10.0, 11.0), (10.0, 17.0)],
                    vec![(14.0, 11.0), (14.0, 17.0)],
                ])
            },
            Icon::Float => {
                let mut outer = vec![(21.0, 9.0)];
                arc(&mut outer, (19.0, 6.0), 2.0, 0.0, -90.0);
                arc(&mut outer, (5.0, 6.0), 2.0, -90.0, -180.0);
                arc(&mut outer, (5.0, 16.0), 2.0, 180.0, 90.0);
                outer.push((8.0, 18.0));
                lines(vec![outer, rounded_rect(12.0, 13.0, 10.0, 7.0, 2.0)])
            },
        }
    }
}

/// Contorno de un escudo (el de Lucide), cerrado.
fn shield() -> Vec<(f32, f32)> {
    let mut right = vec![(12.0, 2.3)];
    quad(&mut right, (12.0, 2.3), (15.0, 5.0), (20.0, 5.3));
    right.push((20.0, 13.0));
    quad(&mut right, (20.0, 13.0), (20.0, 19.5), (12.0, 21.9));
    // El lado izquierdo es el reflejo del derecho.
    let left: Vec<(f32, f32)> = right.iter().rev().skip(1).map(|&(x, y)| (24.0 - x, y)).collect();
    right.extend(left);
    right
}

/// Añade los puntos de una curva de Bézier cuadrática (sin el primero).
fn quad(out: &mut Vec<(f32, f32)>, a: (f32, f32), c: (f32, f32), b: (f32, f32)) {
    for i in 1..=12 {
        let t = i as f32 / 12.0;
        let u = 1.0 - t;
        out.push((u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0, u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1));
    }
}

/// Rectángulo de esquinas redondeadas, cerrado.
fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<(f32, f32)> {
    let mut p = Vec::new();
    arc(&mut p, (x + w - r, y + r), r, -90.0, 0.0);
    arc(&mut p, (x + w - r, y + h - r), r, 0.0, 90.0);
    arc(&mut p, (x + r, y + h - r), r, 90.0, 180.0);
    arc(&mut p, (x + r, y + r), r, 180.0, 270.0);
    p.push(p[0]);
    p
}

fn lines(lines: Vec<Vec<(f32, f32)>>) -> Shape {
    Shape { lines, rings: vec![] }
}

struct Shape {
    /// Polilíneas abiertas (o cerradas repitiendo el primer punto).
    lines: Vec<Vec<(f32, f32)>>,
    /// Circunferencias: centro y radio.
    rings: Vec<((f32, f32), f32)>,
}

/// Añade los puntos de un arco (ángulos en grados, y hacia abajo).
fn arc(out: &mut Vec<(f32, f32)>, c: (f32, f32), r: f32, a0: f32, a1: f32) {
    let steps = ((a1 - a0).abs() / 10.0).ceil().max(2.0) as i32;
    for i in 0..=steps {
        let a = (a0 + (a1 - a0) * i as f32 / steps as f32) * PI / 180.0;
        out.push((c.0 + r * a.cos(), c.1 + r * a.sin()));
    }
}

fn segment_dist(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    let (qx, qy) = (a.0 + t * dx - p.0, a.1 + t * dy - p.1);
    (qx * qx + qy * qy).sqrt()
}

/// Mapa de cobertura (un byte de alfa por píxel) de `size`×`size`.
pub fn rasterize(icon: Icon, size: u32) -> Vec<u8> {
    let shape = icon.shape();
    let k = size as f32 / 24.0;
    let mut out = vec![0u8; (size * size) as usize];
    for py in 0..size {
        for px in 0..size {
            let p = ((px as f32 + 0.5) / k, (py as f32 + 0.5) / k);
            let mut d = f32::MAX;
            for line in &shape.lines {
                for w in line.windows(2) {
                    d = d.min(segment_dist(p, w[0], w[1]));
                }
            }
            for &(c, r) in &shape.rings {
                let (dx, dy) = (p.0 - c.0, p.1 - c.1);
                d = d.min(((dx * dx + dy * dy).sqrt() - r).abs());
            }
            let edge = (d - STROKE / 2.0) * k; // distancia al borde del trazo, en píxeles
            out[(py * size + px) as usize] = ((0.5 - edge).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

/// Anillo de progreso de `size`×`size` px con un trazo de `stroke` px: el arco de `percent`
/// (0 a 100) desde las doce en el sentido de las agujas del reloj, con los extremos redondos.
/// Con 100 es la circunferencia entera (la pista sobre la que va el arco).
pub fn ring(size: u32, stroke: f32, percent: u8) -> Vec<u8> {
    let mut out = vec![0u8; (size * size) as usize];
    if percent == 0 {
        return out;
    }
    let c = size as f32 / 2.0;
    let r = c - stroke / 2.0 - 0.5;
    let sweep = 2.0 * PI * f32::from(percent.min(100)) / 100.0;
    let ends = [(c, c - r), (c + r * sweep.sin(), c - r * sweep.cos())];
    for py in 0..size {
        for px in 0..size {
            let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
            let (dx, dy) = (x - c, y - c);
            // Ángulo desde las doce, creciendo en el sentido de las agujas del reloj.
            let a = dx.atan2(-dy).rem_euclid(2.0 * PI);
            let d = if a <= sweep {
                ((dx * dx + dy * dy).sqrt() - r).abs()
            } else {
                ends.iter().map(|e| ((x - e.0).powi(2) + (y - e.1).powi(2)).sqrt()).fold(f32::MAX, f32::min)
            };
            out[(py * size + px) as usize] = ((0.5 - (d - stroke / 2.0)).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ring_fills_clockwise_from_twelve() {
        let (size, stroke) = (20, 3.0);
        let at = |m: &[u8], x: u32, y: u32| m[(y * size + x) as usize];
        let full = ring(size, stroke, 100);
        let quarter = ring(size, stroke, 25);
        // Arriba, a la derecha, abajo y a la izquierda, sobre el trazo.
        let points = [(10, 2), (17, 10), (10, 17), (2, 10)];
        assert!(points.iter().all(|&(x, y)| at(&full, x, y) > 200));
        assert!(at(&quarter, 13, 2) > 200 && at(&quarter, 17, 6) > 200);
        assert_eq!((at(&quarter, 10, 17), at(&quarter, 2, 10), at(&quarter, 6, 2)), (0, 0, 0));
        assert_eq!(at(&full, 10, 10), 0);
        assert!(ring(size, stroke, 0).iter().all(|&a| a == 0));
    }

    #[test]
    fn icons_have_ink() {
        const ALL: &[Icon] = &[
            Icon::Folder,
            Icon::FolderBadge,
            Icon::File,
            Icon::Branch,
            Icon::ChevronDown,
            Icon::Maximize,
            Icon::Close,
            Icon::Unfold,
            Icon::Bot,
            Icon::Globe,
            Icon::ExternalLink,
            Icon::Copy,
            Icon::Stop,
            Icon::ArrowRight,
            Icon::ArrowLeft,
            Icon::Reload,
            Icon::Trash,
            Icon::Activity,
            Icon::Search,
            Icon::Terminal,
            Icon::Paperclip,
            Icon::Mic,
            Icon::Shield,
            Icon::ShieldOff,
            Icon::Check,
            Icon::PanelLeftClose,
            Icon::PanelLeftOpen,
            Icon::FolderPlus,
            Icon::SquarePen,
            Icon::Archive,
            Icon::ArchiveRestore,
            Icon::Return,
            Icon::Minus,
            Icon::Columns,
            Icon::Float,
            Icon::Plus,
            Icon::Smartphone,
            Icon::Fold,
        ];
        const KEYS: &[char] = &['⌘', '⇧', '⌃', '⌥', '⇥', '↑', '↓', '⏎'];
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(6);
        std::thread::scope(|scope| {
            for batch in ALL.chunks(ALL.len().div_ceil(threads)) {
                scope.spawn(move || {
                    for &icon in batch {
                        let px = rasterize(icon, 32);
                        let ink = px.iter().filter(|&&a| a > 128).count();
                        // Trazo visible, pero sin rellenar la caja.
                        assert!(ink > 40 && ink < 32 * 32 / 2, "{icon:?}: {ink}");
                    }
                });
            }
            scope.spawn(|| {
                for &c in KEYS {
                    let icon = Icon::for_key(c).unwrap();
                    let ink = rasterize(icon, 32).iter().filter(|&&a| a > 128).count();
                    assert!(ink > 25 && ink < 32 * 32 / 2, "{c}: {ink}");
                }
            });
        });
        assert_eq!(Icon::for_key('A'), None);
        // Cada icono tiene su clave en la caché (antes, a partir del 32 se repetían).
        let keys = [Icon::Folder, Icon::Check, Icon::PanelLeftClose, Icon::FolderPlus, Icon::SquarePen]
            .map(|i| i.cache_key(40));
        assert!(keys.iter().enumerate().all(|(i, k)| !keys[..i].contains(k)), "{keys:?}");
        // El centro de ⌘ es el hueco del cuadrado, no trazo.
        assert_eq!(rasterize(Icon::Command, 24)[12 * 24 + 12], 0);
        // Centro de la carpeta vacío; centro del círculo de la rama también.
        assert_eq!(rasterize(Icon::Folder, 24)[12 * 24 + 12], 0);
        assert_eq!(rasterize(Icon::Branch, 24)[6 * 24 + 18], 0);
        assert_ne!(Icon::Folder.cache_key(30), Icon::Branch.cache_key(30));
    }
}
