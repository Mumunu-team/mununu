// A two-clock FIFO with Gray pointers, depth 8.
module fifo #(parameter int A = 3) (
  input  logic wclk, input logic rclk, input logic rst_n,
  input  logic push, input logic pop,
  output logic full, output logic empty);
  logic [A:0] wbin, wgray, rbin, rgray, wq1, wq2, rq1, rq2;
  wire [A:0] wnext = wbin + (A+1)'(push && !full);
  wire [A:0] rnext = rbin + (A+1)'(pop && !empty);
  always_ff @(posedge wclk or negedge rst_n)
    if (!rst_n) begin wbin <= '0; wgray <= '0; rq1 <= '0; rq2 <= '0; end
    else begin wbin <= wnext; wgray <= wnext ^ (wnext >> 1); rq1 <= rgray; rq2 <= rq1; end
  always_ff @(posedge rclk or negedge rst_n)
    if (!rst_n) begin rbin <= '0; rgray <= '0; wq1 <= '0; wq2 <= '0; end
    else begin rbin <= rnext; rgray <= rnext ^ (rnext >> 1); wq1 <= wgray; wq2 <= wq1; end
  assign full  = wgray == {~rq2[A:A-1], rq2[A-2:0]};
  assign empty = rgray == wq2;
  wire [A:0] level = wbin - rbin;
  a_no_overflow: assert property (@(posedge wclk) disable iff (!rst_n) level <= 4'd8);
  a_full: assert property (@(posedge wclk) disable iff (!rst_n) level == 4'd8 |-> full);
  a_empty: assert property (@(posedge rclk) disable iff (!rst_n) level == 4'd0 |-> empty);
  a_gray: assert property (@(posedge wclk) disable iff (!rst_n) $onehot0(wgray ^ $past(wgray)));
  a_wrong: assert property (@(posedge wclk) disable iff (!rst_n) level <= 4'd7);
  a_wrong_exact: assert property (@(posedge wclk) disable iff (!rst_n) full |-> level == 4'd8);
endmodule
