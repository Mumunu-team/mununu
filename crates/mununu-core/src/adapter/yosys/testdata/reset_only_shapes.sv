// mununu#1553: registers an asynchronous reset writes, by what the synchronous branch does.
`define ZERO 1'b0
module leaf #(parameter bit E = 0) (input logic clk, rst_n, input logic [3:0] d, output logic [3:0] q);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= 4'd5;
    else if (E) q <= d;
endmodule

module shapes #(parameter bit HAS = 0) (
    input logic clk, rst_n, rst, e, input logic [3:0] d, output logic [7:0] o);
  typedef struct packed {logic v; logic [2:0] p;} pair_t;
  localparam int MODE = 1;
  // Lost by the plugin.
  logic one, set1, two_a, high, macro_v, blocking_b, wrapped, by_arm;
  logic two_b;  // kept
  logic [3:0] vec, init_v = 4'd2, by_case, nested, only_reset, mem[0:3], looped[0:1];
  logic [7:0] part;
  pair_t s;
  integer i;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) one <= 1'b0; else if (HAS && e) one <= 1'b1;
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) set1 <= 1'b1; else if (HAS) set1 <= e;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) begin
      vec <= 4'd5;  // a comment in the branch
      {two_a, two_b} <= 2'b10;
      init_v <= 4'd7;
      macro_v <= `ZERO;
    end else begin
      two_b <= e;
      if (HAS) vec <= d;
    end
  always @(posedge clk or posedge rst) if (rst) high <= 1; else if (HAS) high <= e;
  always_ff @(posedge clk or negedge rst_n) begin : nest
    if (!rst_n) begin : in_reset
      by_case <= '0; nested <= '1;
    end else begin : run
      case (MODE) 0: by_case <= d; default: ; endcase
      if (e) begin if (HAS) nested <= d; end
    end : run
  end
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) only_reset <= 4'd9; else ;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) for (i = 0; i < 4; i = i + 1) mem[i] <= 4'(i);
    else mem[0] <= d;
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) part <= 8'h5a; else part[3:0] <= d;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) begin s.v <= 1'b1; s.p[2:0] <= 3'd2; end else s.p <= d[2:0];
  always @(posedge clk or negedge rst_n) if (!rst_n) blocking_b = 1'b1; else if (HAS) blocking_b = e;
  leaf #(.E(0)) u_off (.clk, .rst_n, .d, .q(o[3:0]));
  for (genvar g = 0; g < 2; g++) begin : gg
    logic [1:0] z;
    always_ff @(posedge clk or negedge rst_n) if (!rst_n) z <= 2'd2; else if (g == 1) z <= d[1:0];
  end
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin : in_one wrapped <= 1'b1; end : in_one // a block of one statement
    else begin : run_one if (HAS) wrapped <= e; end : run_one
  end
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) begin
      for (int k = 0; k < 2; k++) begin looped[k] <= 4'd3; end
    end else if (HAS) begin : run_loop looped[d[0]] <= d; end : run_loop
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) by_arm <= 1'b1;
    else case (d[1:0])
      2'd0: if (HAS) by_arm <= 1'b0;
      default: ;
    endcase
  // Kept by the plugin, or not a register of a reset branch: none of them is named.
  logic kept, sync_r, self, x_wire, undriven, x_reg, dead;
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) kept <= 1'b0; else kept <= e;
  always_ff @(posedge clk) if (!rst_n) sync_r <= 1'b0; else if (HAS) sync_r <= 1'b1;
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) self <= 1'b0; else self <= HAS ? e : self;
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) x_reg <= 1'b0; else x_reg <= 1'bx;
  assign x_wire = 1'bx;
  always_ff @(posedge clk) if (HAS) dead <= e;
  leaf #(.E(1)) u_on (.clk, .rst_n, .d, .q(o[7:4]));
endmodule
