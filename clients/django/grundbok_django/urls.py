from django.urls import path

from . import views

app_name = "grundbok"

urlpatterns = [
    path("", views.IncomeStatement.as_view(), name="index"),
    path("vouchers/", views.VoucherList.as_view(), name="voucher_list"),
    path("vouchers/<int:pk>/", views.VoucherDetail.as_view(), name="voucher_detail"),
    path("vouchers/<int:pk>/files/<int:file_id>/", views.VoucherFile.as_view(), name="voucher_file"),
    path("income-statement/", views.IncomeStatement.as_view(), name="income_statement"),
    path("balance-sheet/", views.BalanceSheet.as_view(), name="balance_sheet"),
    path("general-ledger/", views.GeneralLedger.as_view(), name="general_ledger"),
]
