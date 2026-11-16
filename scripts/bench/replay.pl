#!/usr/bin/perl
# Reproducción sintética y determinista de una sesión de uso real (~45 s): prompts, listados,
# un diff con colores, un agente tipo Claude Code (spinner + texto que llega a trozos, con
# ráfagas), una compilación ruidosa y una TUI en pantalla alternativa.
use Time::HiRes qw(sleep); $| = 1;
open(my $f, '<', $ARGV[0]) or die; my @src; while (<$f>) { push @src, $_; last if @src >= 6000 } close $f;
my $k = 0; sub line { $src[$k++ % @src] }
sub prompt { print "\033[38;5;39m~/Dev/midterm\033[0m \033[38;5;208mmain\033[0m ❯ "; sleep 0.6; for (split //, $_[0]) { print; sleep 0.03 } print "\r\n"; sleep 0.2 }
prompt('ls -la src'); printf "-rw-r--r--  1 midu  staff  %6d 15 nov 19:%02d \033[38;5;%dm%s.rs\033[0m\r\n", 1000 + $_ * 977 % 90000, $_ % 60, 33 + $_ % 6, "modulo$_" for 1 .. 40;
prompt('git diff'); for (1 .. 400) { my $l = line(); chomp $l; my $c = $_ % 7 == 0 ? 31 : $_ % 5 == 0 ? 32 : 0; print "\033[${c}m", ($c == 31 ? '-' : $c == 32 ? '+' : ' '), $l, "\033[0m\r\n" }
prompt('claude'); my @sp = qw(✶ ✸ ✹ ✺ ✹ ✷);
for my $i (1 .. 250) {   # 20 s de agente: spinner cada 80 ms, una línea de texto cada 5 pasos, una ráfaga cada 60
    if ($i % 60 == 0) { print "\r\033[2K"; print "  ", line() =~ s/\n/\r\n/r for 1 .. 80 }
    elsif ($i % 5 == 0) { my $l = line(); chomp $l; print "\r\033[2K\033[38;5;250m⏺ $l\033[0m\r\n" }
    printf "\r\033[2K\033[38;5;208m%s\033[0m Pensando… (%ds · esc para interrumpir)", $sp[$i % 6], $i * 0.08; sleep 0.08;
}
print "\r\033[2K"; prompt('cargo build --release'); for (1 .. 1500) { printf "\033[1;32m   Compiling\033[0m crate%d v0.%d.%d\r\n", $_, $_ % 9, $_ % 13; sleep 0.001 if $_ % 50 == 0 }
prompt('htop'); print "\033[?1049h\033[H\033[2J";
for my $t (1 .. 20) { print "\033[H"; printf "\033[%d;1H\033[48;5;%dm %5d midu  %5.1f%% %-60s\033[0m", $_, 234 + ($_ + $t) % 4, 1000 + $_ * 37, ($_ * $t) % 100, "proceso-$_ --opcion $t" for 1 .. 40; sleep 0.25 }
print "\033[?1049l"; prompt('clear'); print "\033[H\033[2J\033[3J"; prompt('echo fin'); print "fin\r\n";
