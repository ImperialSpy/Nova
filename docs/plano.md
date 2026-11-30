# Ordem de construção do nova

0. (feito) Desenho, hipóteses, contratos.
1. Bancadas T1 e T2 (programas pequenos, rodam sem o jogo): decidem H1 e H2 antes de qualquer integração.
   -> escritas em 2026-11-29 (nova/bench; `cargo run --release --bin t1` / `--bin t2`), ainda NÃO compiladas nem
      rodadas. PRÓXIMO PASSO DO USUÁRIO: compilar e rodar as duas (de preferência t2 também com NOVA_DEBUG=1 e com
      NOVA_T2_QUEUE=copy) e colar as saídas no diário.
2. nova-mem: modelo de regiões/classes/backing (este repositório, crates/nova-mem) — puro Rust, testável. (feito)
3. nova-gpu: memory.rs (feito: XMem → backings atrás do trait Host, 5 testes); falta o Host de verdade (D3D12:
   GPU upload heap + recurso colocado + Map; buffer reservado + VirtualAlloc NOACCESS; heap de páginas; UpdateTileMappings),
   que depende das respostas da T1/T2. Depois: objetos D3D12X mínimos (device, fila, lista, fence) sobre o host D3D12, com o back end de memória do
   nova; integração com victory-hle (a tabela de exports de xmem e d3d12 aponta para o nova sob uma chave).
4. Primeiro alvo: o menu do jogo (30 fps, poucos draws) com o tradutor de shaders do VIctory.
5. Depois: gameplay da prisão; comparar com o VIctory no mesmo trajeto.

## Virada de 2026-11-29 (15h): o nova vira o renderizador; o VIctory vira fornecedor de peças
Por quê: o estágio A (heap de 32 bits na VRAM dentro do VIctory) mostrou que cada peça do nova enxertada no
victory-gpu briga com a premissa dele (memória do jogo na RAM + cópias + vigilância): leituras da CPU na VRAM vindas
de refresh, descritores (40 mil/frame), fills (10 mil/frame), texturas; menu 8 fps contra 21–23. O problema é o
desenho do victory-gpu (~120 mil linhas, metade é máquina de cópias), não a memória do nova.
O que fica do VIctory (código que não pesa no fps): victory-loader + victory-pe (carregar o exe), victory-hle (sistema:
kernel, áudio, entrada, arquivos... menos xmem gráfico e d3d12x), victory-shader (tradutor RDNA2 → DXIL),
victory-formats (formatos/tiling de textura). Sai: victory-gpu inteiro.
O que o nova faz (crates novas, sobre nova-mem/nova-gpu já testados):
1. nova-d3d12x: os objetos D3D12.X que o jogo chama (device, fila, listas, fence, heaps de descritores, recursos
   colocados, PSO/root signature), com a mesma tabela de métodos que o jogo espera (offsets conferidos no VIctory).
2. Memória: toda memória gráfica pelo XMem do nova (heap de 32 bits, V, C, pools) — feito e testado (t1–t4).
3. Descritores: heap de descritores do jogo = heap de descritores do host, slot a slot; Create*View escreve direto no
   slot do host. Nenhuma leitura de descritor por draw (o VIctory lê 40 mil por frame).
4. Listas: gravadas direto em listas do host, endereço → recurso + offset (nova-gpu list.rs); CB em 16 B por cópia
   na GPU (t4: 0,02 µs) ou view crua.
5. Shaders: victory-shader como biblioteca (traduz + metadados de root/user data); o nova monta root signature e binds.
6. Texturas: recurso do host + detile NA GPU a partir da memória do jogo na VRAM (nunca a CPU lendo VRAM).
Alvo 1: o menu. Primeiro passo: inventário da superfície D3D12.X que o jogo usa (imports, métodos chamados por slot,
o que o VIctory implementa por slot), para dimensionar.
Estágio A (VICTORY_NOVA=1) fica desligado, só como referência de medição.
