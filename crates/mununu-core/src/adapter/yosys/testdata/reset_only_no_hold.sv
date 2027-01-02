// mununu#1553: the plugin loses each of these too, and no hold is written for them.
`define FF(Q) always_ff @(posedge clk or negedge rst_n) if (!rst_n) Q <= 1'b1; else if (HAS) Q <= e;
module no_hold #(parameter bit HAS = 0) (input logic clk, rst_n, e, output logic o);
  logic by_macro, by_task, by_choice, inc;
  logic [3:0] words;
  integer i;
  `FF(by_macro)
  task automatic clear(); by_task <= 1'b0; endtask
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) clear(); else if (HAS) by_task <= e;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin by_choice = 1'b1; if (by_choice) inc = 1'b0; end
    else if (HAS) begin by_choice = e; inc = e; end
  always @(posedge clk or negedge rst_n)
    if (!rst_n) for (i = 0; i < 4; i = i + 1) words[i] <= 1'b1; else if (HAS) words <= '0;
  assign o = i[0];
endmodule
