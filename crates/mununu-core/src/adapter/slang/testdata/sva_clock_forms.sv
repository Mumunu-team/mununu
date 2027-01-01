// mununu#1512 — every way the clocking event and the enabling condition of a concurrent
// assertion are written. The labels are the rows of
// `x1512_every_form_of_the_event_and_the_condition_is_carried_or_refused`.
`define CHECK(name, e, p) name: assert property (@(e) p);

module bound (input logic clk, input logic en, input logic a);
  bound_iff: assert property (@(posedge clk iff en) a);
endmodule

module with_default (input logic clk, input logic en, input logic a, input logic b);
  default clocking @(posedge clk iff en); endclocking
  def_iff: assert property (a);
  def_iff_seq: assert property (a |=> b);
  def_own: assert property (@(posedge clk) a |=> b);
  if (1) begin : g
    def_nested: assert property (a);
  end
  always @(posedge clk) def_block: assert property (a |=> b);
endmodule

module with_named_default (input logic clk, input logic a);
  clocking cb @(negedge clk);
    property held; !a; endproperty
  endclocking
  default clocking cb;
  named_default: assert property (a);
  cb_property: assert property (cb.held);
  cb_event: assert property (@(cb) a);
endmodule

module with_two_blocks (input logic clk, input logic a);
  clocking c1 @(negedge clk); endclocking
  clocking c2 @(posedge clk); endclocking
  default clocking c1;
  two_blocks: assert property (a);
endmodule

module forms (input logic clk, input logic clk2, input logic rst_n, input logic en,
              input logic a, input logic b, input logic c, input logic [1:0] s,
              output logic q);
  property own_clock; @(negedge clk) a; endproperty
  property own_iff; @(posedge clk iff en) a; endproperty
  property unclocked; a |=> b; endproperty
  property by_event(ev); @(ev) a; endproperty
  sequence seq_clk; @(negedge clk) a ##1 b; endsequence
  sequence seq_pos; @(posedge clk) a ##1 b; endsequence
  logic tmp;
  always_ff @(posedge clk) if (!rst_n) q <= 1'b0; else q <= a;

  // The event itself.
  own_pos: assert property (@(posedge clk) a);
  own_neg: assert property (@(negedge clk) a);
  own_both: assert property (@(edge clk) a);
  own_level: assert property (@(clk) a);
  own_list: assert property (@(posedge clk or posedge clk2) a);
  own_data: assert property (@(posedge en) a);
  own_expr: assert property (@(posedge (clk & en)) a);
  own_other: assert property (@(posedge clk2) a);
  `CHECK(own_macro, negedge clk, a)
  own_named: assert property (own_clock);
  own_named_iff: assert property (own_iff);
  own_named_plain: assert property (@(posedge clk) unclocked);
  own_named_event: assert property (by_event(negedge clk));
  own_restrict: restrict property (@(posedge clk) a);

  // `iff`.
  iff_one: assert property (@(posedge clk iff en) a);
  iff_impl: assert property (@(posedge clk iff en) a |-> b);
  iff_dis: assert property (@(posedge clk iff en) disable iff (!rst_n) a);
  iff_assume: assume property (@(posedge clk iff en) a);
  iff_cover: cover property (@(posedge clk iff en) a);
  iff_next: assert property (@(posedge clk iff en) a |=> b);
  iff_delay: assert property (@(posedge clk iff en) a |-> ##[1:2] b);
  iff_past: assert property (@(posedge clk iff en) a |-> $past(b));
  iff_rose: assert property (@(posedge clk iff en) $rose(a) |-> b);
  iff_live: assert property (@(posedge clk iff en) a |-> s_eventually b);
  iff_cover_seq: cover property (@(posedge clk iff en) a ##1 b);
  iff_inside: assert property (@(posedge clk) a |=> @(posedge clk iff en) b);

  iff_ungated: assert property (@(posedge clk iff en) a |-> @(posedge clk) b);

  // Several clocks.
  two_clocks: assert property (@(posedge clk) a |=> @(posedge clk2) b);
  two_edges: assert property (@(posedge clk) a |=> @(negedge clk) b);
  same_clock: assert property (@(posedge clk) a |=> @(posedge clk) b);
  seq_same: assert property (@(posedge clk) seq_pos |-> b);
  seq_clock: assert property (@(posedge clk) seq_clk |-> b);
  past_gate: assert property (@(posedge clk) $past(a, 1, en));
  past_clock: assert property (@(posedge clk) $past(a, 1, , @(posedge clk2)));

  covers_seq: cover sequence (@(negedge clk) a ##1 b);

  // Procedural code on one clock.
  always @(posedge clk) begin
    proc_plain: assert property (a);
    proc_own: assert property (@(posedge clk) a |=> b);
    if (en) proc_if: assert property (a);
    else proc_else: assume property (a);
    if (en) begin
      proc_next: assert property (a |=> b);
      proc_seq: assert property (a ##1 b |-> c);
      proc_dis: assert property (disable iff (!rst_n) a |-> ##1 b);
      proc_delay: assert property (##1 b);
      proc_live: assert property (s_eventually b);
      proc_until: assert property (a until b);
      proc_cover: cover property (a);
      proc_cover_seq: cover property (a ##1 b);
      proc_cover_impl: cover property (a |-> b);
      proc_assume_next: assume property (a |=> b);
      proc_rep: assert property (a [*2] |-> b);
      proc_own_iff: assert property (@(posedge clk iff c) a);
      if (c) proc_nested: assert property (a);
    end
    case (s)
      2'd1: proc_case: assert property (a);
      2'd2, 2'd3: proc_case_two: assume property (a);
      default: proc_default: assert property (a);
    endcase
    casez (s)
      2'b1?: proc_casez: assert property (a);
      default: ;
    endcase
    for (int i = 0; i < 2; i++) proc_loop: assert property (s[i]);
    proc_frozen: assert property (a |=> const'(b));
  end
  always @(posedge clk iff en) proc_iff: assert property (a);
  always @(posedge clk iff en) proc_iff_next: assert property (a |=> b);
  always @(posedge clk iff en) proc_iff_own: assert property (@(posedge clk) a |=> b);
  always @(negedge clk) proc_neg: assert property (a);
  always @(negedge clk) proc_neg_own: assert property (@(posedge clk) a);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) tmp <= 1'b0;
    else begin
      tmp <= a;
      proc_reset: assert property (a);
      if (en) proc_reset_if: assert property (a |=> b);
    end
  always @(posedge clk or negedge rst_n) begin
    if (!rst_n) ;
    if (en) proc_reset_open: assert property (@(posedge clk) a);
  end
  logic var_b;
  always @(posedge clk) begin
    automatic logic loc;
    loc = a;
    var_b = a & b;
    if (var_b) proc_blocking: assert property (a);
    if (en) proc_local: assert property (@(posedge clk) loc);
  end
  always @(posedge clk) begin
    if (en) proc_delayed: assert property (@(posedge clk) a);
    #1 ;
  end
  always_comb if (en) proc_comb: assert property (@(posedge clk) a);
  initial proc_initial: assume property (@(posedge clk) a);
  initial forever @(posedge clk) proc_forever: assert property (@(posedge clk) a);

  checker chk (logic e, logic v);
    chk_in: assert property (@(posedge e) v);
  endchecker
  chk u_item (clk, a);
  always @(posedge clk) if (en) chk u_proc (clk, b);

  with_default u_def (.clk(clk), .en(en), .a(a), .b(b));
  with_named_default u_named (.clk(clk), .a(a));
  with_two_blocks u_two (.clk(clk), .a(a));
  bind forms bound u_bound (.clk(clk), .en(en), .a(a));
endmodule
